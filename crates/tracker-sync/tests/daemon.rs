//! The daemon loop syncs with no command from the user (AC-28): at start,
//! when another process changes the store, and on its poll interval.

#![allow(clippy::expect_used)]

mod support;

use std::{
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use support::{BACKEND, InProcess, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_crypto::RecoveryPhrase;
use tracker_store::Store;
use tracker_sync::{
    DaemonSettings, Enroll, Transport, create_account, join_account, run_daemon, sync_once,
};

const INBOX: [u8; 16] = [1; 16];

fn enroll<'a>(phrase: &'a RecoveryPhrase, file: &'a tracker_sync::FileSecretStore) -> Enroll<'a> {
    Enroll {
        relay: origin(),
        phrase,
        invite_code: None,
        secrets: file,
        backend: BACKEND,
    }
}

fn now() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_millis(),
    )
    .expect("ms")
}

fn first(relay: &impl Transport, phrase: &RecoveryPhrase) -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    add_project(&mut store, INBOX, "Inbox");
    add_task(&mut store, INBOX, "first");
    let file = secrets(home.path());
    create_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("create");
    sync_once(&mut store, relay, &file, &mut random(), now(), None).expect("sync");
    (home, store)
}

fn joined(relay: &impl Transport, phrase: &RecoveryPhrase) -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    let file = secrets(home.path());
    join_account(&mut store, relay, &mut random(), enroll(phrase, &file)).expect("join");
    home
}

/// Runs a daemon for the store in `home` until the returned flag is set.
fn start(
    relay: &InProcess,
    home: &std::path::Path,
    poll: Duration,
) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let stop = Arc::new(AtomicBool::new(false));
    let handle = std::thread::spawn({
        let (relay, home, stop) = (relay.clone(), home.to_owned(), Arc::clone(&stop));
        move || {
            let mut store = store(&home);
            let settings = DaemonSettings {
                poll,
                check: Duration::from_millis(20),
                name: None,
            };
            run_daemon(
                &mut store,
                &relay,
                &secrets(&home),
                &settings,
                &stop,
                |_| {},
            )
            .expect("daemon");
        }
    });
    (stop, handle)
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn titles(store: &Store) -> Vec<String> {
    store
        .load_summary()
        .expect("view")
        .tasks
        .into_values()
        .map(|task| task.title)
        .collect()
}

#[test]
fn the_daemon_syncs_at_start_and_on_its_poll_interval() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (first_home, mut first) = first(&relay, &phrase);
    let home = joined(&relay, &phrase);
    let (stop, handle) = start(&relay, home.path(), Duration::from_millis(200));
    let observer = store(home.path());

    wait_for("the first pull", || {
        titles(&observer).contains(&"first".to_owned())
    });
    add_task(&mut first, INBOX, "later");
    sync_once(
        &mut first,
        &relay,
        &secrets(first_home.path()),
        &mut random(),
        now(),
        None,
    )
    .expect("sync");
    wait_for("a periodic pull", || {
        titles(&observer).contains(&"later".to_owned())
    });

    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    handle.join().expect("daemon thread");
}

#[test]
fn a_change_from_another_process_is_pushed_without_waiting_for_the_poll() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (first_home, mut first) = first(&relay, &phrase);
    let home = joined(&relay, &phrase);
    let (stop, handle) = start(&relay, home.path(), Duration::from_secs(3600));
    let mut cli = store(home.path());
    wait_for("the first pull", || {
        titles(&cli).contains(&"first".to_owned())
    });

    // Another connection, as the CLI would be, writes a task.
    add_task(&mut cli, INBOX, "from the CLI");

    wait_for("the push", || {
        sync_once(
            &mut first,
            &relay,
            &secrets(first_home.path()),
            &mut random(),
            now(),
            None,
        )
        .expect("sync");
        titles(&first).contains(&"from the CLI".to_owned())
    });
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    handle.join().expect("daemon thread");
}

#[test]
fn the_daemon_keeps_running_while_offline() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first(&relay, &phrase);
    let home = joined(&relay, &phrase);
    let stop = AtomicBool::new(false);
    let mut store = store(home.path());
    let offline = support::Failing {
        inner: relay.clone(),
        path: "/",
        after_sending: false,
        failures: std::sync::atomic::AtomicUsize::new(usize::MAX),
    };
    let mut cycles = 0;
    let settings = DaemonSettings {
        poll: Duration::from_millis(10),
        check: Duration::from_millis(5),
        name: None,
    };

    run_daemon(
        &mut store,
        &offline,
        &secrets(home.path()),
        &settings,
        &stop,
        |result| {
            assert!(
                matches!(result, Err(tracker_sync::SyncError::Offline(_))),
                "{result:?}"
            );
            cycles += 1;
            if cycles == 3 {
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        },
    )
    .expect("offline is not fatal");
    assert_eq!(cycles, 3);
}

#[test]
fn each_sync_records_success_and_failure_but_offline_is_not_an_error() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (home, mut store) = first(&relay, &phrase);
    let file = secrets(home.path());
    let status = store.sync_status().expect("status");
    assert!(status.last_success.is_some(), "the first sync succeeded");
    assert_eq!(status.last_error, None);

    let offline = support::Failing {
        inner: relay.clone(),
        path: "/",
        after_sending: false,
        failures: std::sync::atomic::AtomicUsize::new(usize::MAX),
    };
    assert!(sync_once(&mut store, &offline, &file, &mut random(), now(), None).is_err());
    assert_eq!(
        store.sync_status().expect("status").last_error,
        None,
        "offline is normal"
    );

    let broken = support::Rejecting {
        inner: relay.clone(),
    };
    assert!(sync_once(&mut store, &broken, &file, &mut random(), now(), None).is_err());
    let failed = store.sync_status().expect("status");
    assert!(
        failed
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("503")),
        "{failed:?}"
    );
    assert_eq!(
        failed.last_success, status.last_success,
        "the last success is kept"
    );

    sync_once(&mut store, &relay, &file, &mut random(), now(), None).expect("sync");
    assert_eq!(
        store.sync_status().expect("status").last_error,
        None,
        "a success clears it"
    );
}

/// A transport that fails the test if anything uses it.
struct Forbidden;

impl Transport for Forbidden {
    fn send(
        &self,
        request: tracker_sync::Request<'_>,
    ) -> Result<tracker_sync::Response, tracker_sync::TransportError> {
        panic!(
            "the network was used: {:?} {}",
            request.method, request.path
        );
    }
}

#[test]
fn nothing_uses_the_network_unless_sync_is_enabled() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    // Never enabled.
    let never = tempfile::tempdir().expect("home");
    let mut store = store(never.path());
    add_project(&mut store, INBOX, "Inbox");
    let file = secrets(never.path());
    let settings = DaemonSettings {
        poll: Duration::from_millis(1),
        check: Duration::from_millis(1),
        name: None,
    };
    run_daemon(
        &mut store,
        &Forbidden,
        &file,
        &settings,
        &AtomicBool::new(false),
        |_| panic!("no sync runs"),
    )
    .expect("daemon");
    assert!(sync_once(&mut store, &Forbidden, &file, &mut random(), now(), None).is_err());

    // Disabled after enrolling.
    let (home, mut enrolled) = first(&relay, &phrase);
    enrolled
        .set_enrollment_state(tracker_store::EnrollmentState::Disabled)
        .expect("disable");
    add_task(&mut enrolled, INBOX, "made while disabled");
    let file = secrets(home.path());
    run_daemon(
        &mut enrolled,
        &Forbidden,
        &file,
        &settings,
        &AtomicBool::new(false),
        |_| panic!("no sync runs"),
    )
    .expect("daemon");
    assert!(sync_once(&mut enrolled, &Forbidden, &file, &mut random(), now(), None).is_err());
}

#[test]
fn a_wake_starts_a_sync_without_waiting_for_the_next_check() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first(&relay, &phrase);
    let home = joined(&relay, &phrase);
    let (wake, woken) = std::sync::mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let syncs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handle = std::thread::spawn({
        let (relay, home, stop, syncs) = (
            relay.clone(),
            home.path().to_owned(),
            Arc::clone(&stop),
            Arc::clone(&syncs),
        );
        move || {
            let mut store = store(&home);
            // Neither the poll nor the change check would run again for an hour.
            let settings = DaemonSettings {
                poll: Duration::from_secs(3600),
                check: Duration::from_secs(3600),
                name: None,
            };
            tracker_sync::run_daemon_with_wake(
                &mut store,
                &relay,
                &secrets(&home),
                &settings,
                &stop,
                &woken,
                |_| {
                    syncs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                },
            )
            .expect("daemon");
        }
    });
    wait_for("the first sync", || {
        syncs.load(std::sync::atomic::Ordering::SeqCst) == 1
    });

    wake.send(()).expect("wake");

    wait_for("a woken sync", || {
        syncs.load(std::sync::atomic::Ordering::SeqCst) == 2
    });
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    wake.send(()).expect("wake to stop");
    handle.join().expect("daemon thread");
}

#[test]
fn changes_too_large_for_the_relay_are_reported_while_the_rest_syncs() {
    let relay = InProcess::with_config(tracker_server::Config {
        // Keyring records fit; ops, which are larger, do not.
        max_ciphertext_bytes: 130,
        ..tracker_server::Config::new(origin())
    });
    let home = tempfile::tempdir().expect("home");
    let mut store = store(home.path());
    add_project(&mut store, INBOX, "Inbox");
    add_task(&mut store, INBOX, "first");
    let file = secrets(home.path());
    create_account(&mut store, &relay, &mut random(), enroll(&phrase(1), &file)).expect("create");

    let outcome = sync_once(&mut store, &relay, &file, &mut random(), now(), None)
        .expect("sync itself works");

    assert_eq!(outcome.push.too_large.len(), 2);
    assert_eq!(outcome.push.limit, 130);
    assert!(outcome.push.too_large.iter().all(|op| op.bytes > 130));
    let status = store.sync_status().expect("status");
    assert!(status.last_success.is_some(), "the rest of sync succeeded");
    let error = status.last_error.expect("the unsent changes are reported");
    for expected in ["2 changes", "130 bytes", "TRACKER_SERVER_MAX_OP_BYTES"] {
        assert!(
            error.contains(expected),
            "{expected:?} missing from {error:?}"
        );
    }
}

/// Runs a daemon that syncs once at start and then once per wake (its poll
/// and change check never run), and wakes it `wakes` times, each only after
/// the sync before it. Returns every sync's error.
fn wake_one_by_one(
    transport: &impl Transport,
    home: &std::path::Path,
    wakes: usize,
) -> Vec<Option<String>> {
    let (wake, woken) = std::sync::mpsc::channel();
    let stop = AtomicBool::new(false);
    let mut results = Vec::new();
    tracker_sync::run_daemon_with_wake(
        &mut store(home),
        transport,
        &secrets(home),
        &DaemonSettings {
            poll: Duration::from_secs(3600),
            check: Duration::from_secs(3600),
            name: None,
        },
        &stop,
        &woken,
        |result| {
            results.push(result.as_ref().err().map(ToString::to_string));
            if results.len() > wakes {
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            wake.send(()).expect("wake");
        },
    )
    .expect("daemon");
    results
}

#[test]
fn a_burst_of_changes_stays_within_the_relays_rate_limits() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first(&relay, &phrase);
    let home = joined(&relay, &phrase);
    let transport = support::Counting {
        inner: relay.rate_limited(),
        path: "/v1/challenges",
        count: std::sync::atomic::AtomicUsize::new(0),
    };

    // More than the 20 challenges a minute that the relay allows an address.
    let results = wake_one_by_one(&transport, home.path(), 24);

    assert_eq!(results, vec![None; 25]);
    assert_eq!(
        transport.count.into_inner(),
        1,
        "the daemon signs in once and keeps its session"
    );
}

#[test]
fn the_daemon_signs_in_again_when_its_session_ends() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first(&relay, &phrase);
    let home = joined(&relay, &phrase);
    let transport = support::Counting {
        inner: support::ExpiresOnce {
            inner: relay,
            expired: AtomicBool::new(false),
        },
        path: "/v1/challenges",
        count: std::sync::atomic::AtomicUsize::new(0),
    };

    let results = wake_one_by_one(&transport, home.path(), 2);

    assert_eq!(results, vec![None; 3]);
    assert_eq!(transport.count.into_inner(), 2);
}

#[test]
fn wakes_that_arrive_during_a_sync_share_the_next_one() {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first(&relay, &phrase);
    let home = joined(&relay, &phrase);
    let (wake, woken) = std::sync::mpsc::channel();
    let stop = AtomicBool::new(false);
    let mut syncs = 0;
    // The change check stops the daemon if nothing else wakes it.
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(1));
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        tracker_sync::run_daemon_with_wake(
            &mut store(home.path()),
            &relay,
            &secrets(home.path()),
            &DaemonSettings {
                poll: Duration::from_secs(3600),
                check: Duration::from_millis(20),
                name: None,
            },
            &stop,
            &woken,
            |result| {
                assert!(result.is_ok(), "{result:?}");
                syncs += 1;
                if syncs == 1 {
                    for _ in 0..10 {
                        wake.send(()).expect("wake");
                    }
                }
            },
        )
        .expect("daemon");
    });
    assert_eq!(syncs, 2);
}

/// Runs a daemon against a relay that limits its first `limited` requests,
/// until a sync succeeds. Returns each sync's recorded error, and the time
/// it all took.
fn sync_through_rate_limit(limited: usize) -> (Vec<Option<String>>, Duration) {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let (_first_home, _first) = first(&relay, &phrase);
    let home = joined(&relay, &phrase);
    let transport = support::RateLimited {
        inner: relay,
        limited: std::sync::atomic::AtomicUsize::new(limited),
        retry_after: Some(1),
    };
    let observer = store(home.path());
    let stop = AtomicBool::new(false);
    let mut recorded = Vec::new();
    let began = Instant::now();
    run_daemon(
        &mut store(home.path()),
        &transport,
        &secrets(home.path()),
        // Without a wait, the short poll would retry at once.
        &DaemonSettings {
            poll: Duration::from_millis(10),
            check: Duration::from_millis(5),
            name: None,
        },
        &stop,
        |result| {
            recorded.push(observer.sync_status().expect("status").last_error);
            if result.is_ok() {
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        },
    )
    .expect("daemon");
    (recorded, began.elapsed())
}

#[test]
fn the_daemon_waits_out_a_rate_limit_without_reporting_a_failure() {
    let (recorded, took) = sync_through_rate_limit(1);

    assert_eq!(recorded, [None, None], "one retry, and no warning");
    assert!(took >= Duration::from_secs(1), "{took:?}");
}

#[test]
fn a_rate_limit_that_outlasts_the_wait_is_reported() {
    let (recorded, _) = sync_through_rate_limit(2);

    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[0], None);
    assert!(
        recorded[1]
            .as_deref()
            .is_some_and(|error| error.contains("429")),
        "{recorded:?}"
    );
    assert_eq!(recorded[2], None, "a success clears it");
}
