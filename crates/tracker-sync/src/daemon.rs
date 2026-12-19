//! The daemon's main loop (architecture §8.5). IPC wake-ups and lifecycle
//! commands are separate (M2-E.2, M2-E.3); this loop already notices local
//! changes through the store's `data_version`, so a missed wake-up only
//! delays a sync until the next check.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tracker_crypto::SecureRandom;
use tracker_store::Store;

use crate::{OsRandom, PullReport, PushReport, SecretStore, SyncEngine, SyncError, Transport};

/// The result of one sync: keyring, then push, then pull.
#[derive(Debug, Default)]
pub struct SyncOutcome {
    /// What adopting the account changed, on the sync that adopted it.
    pub adoption: Option<tracker_core::Adoption>,
    pub push: PushReport,
    pub pull: PullReport,
}

/// Syncs a store once. `now` is local time in Unix milliseconds.
pub fn sync_once<T: Transport + ?Sized>(
    store: &mut Store,
    transport: &T,
    secrets: &dyn SecretStore,
    random: &mut impl SecureRandom,
    now: u64,
) -> Result<SyncOutcome, SyncError> {
    let result = (|| {
        let mut engine = SyncEngine::open(store, transport, secrets)?;
        let adoption = engine.sync_keyring(random)?;
        let push = engine.push(random)?;
        let pull = engine.pull(now)?;
        Ok(SyncOutcome {
            adoption,
            push,
            pull,
        })
    })();
    // Being offline, or another sync running, is normal and not a failure.
    match &result {
        Ok(outcome) => match outcome.pull.faults.first() {
            None => {
                store.record_sync_success(now)?;
                // The rest synced, but these never will until the relay's
                // limit is raised, so they stay in the status (TRK-121).
                if let Some(message) = too_large_message(&outcome.push) {
                    store.record_sync_failure(&message)?;
                }
            }
            Some((stream, error)) => {
                store.record_sync_failure(&format!("stream {stream}: {error}"))?;
            }
        },
        Err(SyncError::Offline(_) | SyncError::Busy | SyncError::NotEnrolled) => {}
        Err(error) => store.record_sync_failure(&error.to_string())?,
    }
    result
}

/// Why some changes stay unsent, or `None` if none are too large.
fn too_large_message(push: &PushReport) -> Option<String> {
    let largest = push.too_large.iter().map(|op| op.bytes).max()?;
    let count = push.too_large.len();
    let changes = if count == 1 {
        "change is"
    } else {
        "changes are"
    };
    Some(format!(
        "{count} {changes} larger than the relay accepts ({} bytes; the largest is {largest} bytes) and will not be sent; \
         the relay's operator can raise TRACKER_SERVER_MAX_OP_BYTES",
        push.limit
    ))
}

#[derive(Debug, Clone)]
pub struct DaemonSettings {
    /// How often to sync when nothing else wakes the daemon; the config key
    /// `sync_poll_seconds`.
    pub poll: Duration,
    /// How often to look for changes made by other processes.
    pub check: Duration,
}

impl DaemonSettings {
    pub fn new(poll: Duration) -> Self {
        Self {
            poll,
            check: Duration::from_secs(1),
        }
    }
}

/// Syncs at start, after another process changes the store, and every poll
/// interval, until `stop` is set. Every sync's result goes to `report`; being
/// offline or failing does not stop the loop. It ends without error if the
/// store is no longer enrolled.
pub fn run_daemon<T: Transport + ?Sized>(
    store: &mut Store,
    transport: &T,
    secrets: &dyn SecretStore,
    settings: &DaemonSettings,
    stop: &AtomicBool,
    report: impl FnMut(&Result<SyncOutcome, SyncError>),
) -> Result<(), SyncError> {
    let (_never, wake) = std::sync::mpsc::channel();
    run_daemon_with_wake(store, transport, secrets, settings, stop, &wake, report)
}

/// As `run_daemon`, and also syncs at once when `wake` receives, as the
/// local socket does after a write. A wake also lets `stop` take effect.
pub fn run_daemon_with_wake<T: Transport + ?Sized>(
    store: &mut Store,
    transport: &T,
    secrets: &dyn SecretStore,
    settings: &DaemonSettings,
    stop: &AtomicBool,
    wake: &Receiver<()>,
    mut report: impl FnMut(&Result<SyncOutcome, SyncError>),
) -> Result<(), SyncError> {
    let mut seen = None;
    let mut next_poll = Instant::now();
    let mut woken = false;
    while !stop.load(Ordering::SeqCst) {
        // A store deleted under it, as a test's temporary one, ends the daemon.
        if !store.path().exists() {
            return Ok(());
        }
        // Only other connections change data_version, so the daemon's own
        // pulls do not wake it.
        let version = store.data_version()?;
        if woken || seen != Some(version) || Instant::now() >= next_poll {
            woken = false;
            seen = Some(version);
            let result = sync_once(store, transport, secrets, &mut OsRandom, now_ms());
            match &result {
                Err(SyncError::NotEnrolled) => return Ok(()),
                Err(SyncError::SecretsMissing) => return result.map(|_| ()),
                _ => report(&result),
            }
            next_poll = Instant::now() + settings.poll;
        }
        match wake.recv_timeout(settings.check) {
            Ok(()) => woken = true,
            Err(RecvTimeoutError::Timeout) => {}
            // Nothing can wake it; just wait for the next check.
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(settings.check),
        }
    }
    Ok(())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}
