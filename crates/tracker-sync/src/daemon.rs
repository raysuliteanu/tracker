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
use tracker_proto::ErrorCode;
use tracker_store::Store;

use crate::{
    OsRandom, PullReport, PushReport, SecretStore, SyncEngine, SyncError, Transport,
    engine::DeviceSession,
};

/// How long the daemon waits when a rate-limited answer does not say, and
/// the longest it waits whatever the relay says.
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(60);
const MAX_RATE_LIMIT_WAIT: Duration = Duration::from_secs(60 * 60);

/// The result of one sync: keyring, then rosters and unfinished invitations,
/// then push, then pull.
#[derive(Debug, Default)]
pub struct SyncOutcome {
    /// What adopting the account changed, on the sync that adopted it.
    pub adoption: Option<tracker_core::Adoption>,
    #[cfg(feature = "sharing")]
    pub sharing: crate::SharingReport,
    pub push: PushReport,
    pub pull: PullReport,
    /// This device's removals of other devices that the sync finished or
    /// that wait for the phrase.
    pub device_changes: crate::DeviceChanges,
}

/// Syncs a store once. `now` is local time in Unix milliseconds. `name` is
/// the configured display name, which the sync says in shared projects that
/// do not show it yet, as after an acceptance interrupted before saying it.
pub fn sync_once<T: Transport + ?Sized>(
    store: &mut Store,
    transport: &T,
    secrets: &dyn SecretStore,
    random: &mut impl SecureRandom,
    now: u64,
    name: Option<&str>,
) -> Result<SyncOutcome, SyncError> {
    let result = sync(store, transport, secrets, random, now, name, &mut None);
    record(store, &result, now)?;
    result
}

/// Syncs, continuing `session` and leaving the one to continue next time.
fn sync<T: Transport + ?Sized>(
    store: &mut Store,
    transport: &T,
    secrets: &dyn SecretStore,
    random: &mut impl SecureRandom,
    now: u64,
    name: Option<&str>,
    session: &mut Option<DeviceSession>,
) -> Result<SyncOutcome, SyncError> {
    let mut engine = SyncEngine::open(store, transport, secrets)?;
    engine.resume_session(*session);
    let result = (|| {
        engine.sync_device_list()?;
        let adoption = engine.sync_keyring(random)?;
        #[cfg(feature = "sharing")]
        let mut sharing = engine.sync_sharing(random, now)?;
        #[cfg_attr(not(feature = "sharing"), allow(unused_mut))]
        let mut push = engine.push(random)?;
        let pull = engine.pull(now)?;
        // After the pull, which may bring a joined project's ops: a name is
        // said only in a project that is here.
        // After the pull, which brings what members wrote before a removal,
        // so that the unassigning sees their assignments.
        #[cfg(feature = "sharing")]
        match engine.complete_removals(&pull, now) {
            Ok(0) => {}
            Ok(completed) => {
                sharing.removals_completed = completed;
                push.add(engine.push(random)?);
            }
            Err(crate::SharingError::Sync(error)) => return Err(error),
            Err(error) => sharing.unfinished_removals.push((None, error)),
        }
        #[cfg(feature = "sharing")]
        if let Some(name) = name {
            if !engine.say_names_unsaid(name, now)?.is_empty() {
                push.add(engine.push(random)?);
            }
            sharing.names_unsaid = engine.names_unsaid()?;
        }
        #[cfg(not(feature = "sharing"))]
        let _ = name;
        // Last, after the push: a retirement sends what is unsent first.
        let device_changes = engine.finish_device_changes(now)?;
        Ok(SyncOutcome {
            adoption,
            #[cfg(feature = "sharing")]
            sharing,
            push,
            pull,
            device_changes,
        })
    })();
    let result = result.map_err(|error| engine.after_refusal(error));
    *session = engine.session();
    let identity = engine.keyring_identity();
    drop(engine);
    // `sync_keyring` adopts the identity before it proposes one, so the
    // account's first device, which proposes it, would record its Inbox only
    // at the next sync (TRK-248).
    if let Some((_, inbox)) = identity {
        let inbox = tracker_core::ProjectId::from_bytes(inbox);
        if store.account_inbox()? != Some(inbox) {
            store.set_account_inbox(inbox)?;
        }
    }
    result
}

/// Records a sync's result for `tracker sync status`.
fn record(
    store: &mut Store,
    result: &Result<SyncOutcome, SyncError>,
    now: u64,
) -> Result<(), SyncError> {
    // A joined project can arrive here, on another device of the account,
    // or change its key, after its acceptance (design §6.9).
    #[cfg(feature = "sharing")]
    if result.is_ok() {
        store.alias_joined_projects()?;
    }
    #[cfg(feature = "sharing")]
    let removal = match result {
        Ok(outcome) => removal_message(store, outcome)?,
        Err(_) => None,
    };
    // Being offline, or another sync running, is normal and not a failure.
    match result {
        #[cfg(feature = "sharing")]
        Ok(outcome) if !outcome.sharing.faults.is_empty() => {
            let (project, fault) = &outcome.sharing.faults[0];
            store.record_sync_failure(&format!("roster of project {project}: {fault}"))?;
        }
        // Commands read only the store, so a removal that waits is said
        // here, before the stream it stops. A pure wait is no failure.
        #[cfg(feature = "sharing")]
        Ok(outcome) if let Some((message, wait)) = &removal => {
            if *wait && waits_only(store, outcome)? {
                store.record_sync_wait(now, message)?;
            } else {
                store.record_sync_failure(message)?;
            }
        }
        Ok(outcome) => match outcome.pull.faults.first() {
            None => {
                // Nothing stops for it: only what the removed device signs
                // still counts there, which the person should know.
                #[cfg(feature = "sharing")]
                match device_cut_wait(store, &outcome.sharing.waiting_for_device_cuts)? {
                    Some(message) => store.record_sync_wait(now, &message)?,
                    None => store.record_sync_success(now)?,
                }
                #[cfg(not(feature = "sharing"))]
                store.record_sync_success(now)?;
                // The rest synced, but these never will until the relay's
                // limit is raised, so they stay in the status (TRK-121).
                if let Some(message) = too_large_message(&outcome.push) {
                    store.record_sync_failure(&message)?;
                }
                // Said once: they left the outbox, so the next sync clears it.
                if let Some(message) = refused_message(&outcome.push) {
                    store.record_sync_failure(&message)?;
                }
                // Likewise until an upgrade: commands read only the store.
                #[cfg(feature = "sharing")]
                if let Some(message) = skipped_message(&outcome.sharing) {
                    store.record_sync_failure(&message)?;
                }
            }
            Some((stream, error)) => {
                store.record_sync_failure(&stream_fault_message(store, stream, error)?)?;
            }
        },
        Err(SyncError::Offline(_) | SyncError::Busy | SyncError::NotEnrolled) => {}
        Err(error) => store.record_sync_failure(&error.to_string())?,
    }
    Ok(())
}

/// How long to wait before the next request, if the relay limited this one.
fn rate_limit_wait(result: &Result<SyncOutcome, SyncError>) -> Option<Duration> {
    match result {
        Err(SyncError::Rejected {
            code: ErrorCode::RateLimited,
            retry_after,
            ..
        }) => Some(
            retry_after
                .map_or(RATE_LIMIT_WAIT, Duration::from_secs)
                .min(MAX_RATE_LIMIT_WAIT),
        ),
        _ => None,
    }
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

/// Changes to shared projects this account may not make, or `None` if
/// there are none. They left the outbox, so the next sync clears this. They
/// apply on this device only; a newer value from the owner brings it back in
/// line with everyone else.
fn refused_message(push: &PushReport) -> Option<String> {
    Some(match push.refused.len() {
        0 => return None,
        1 => "1 change to a shared project was not sent and never will be: only the project's \
              owner may make it, so it shows on this device only; ask the owner to make the \
              change, and their newer value replaces it here"
            .to_owned(),
        count => format!(
            "{count} changes to shared projects were not sent and never will be: only the \
             project's owner may make them, so they show on this device only; ask the owner to \
             make the changes, and their newer values replace them here"
        ),
    })
}

/// The streams of shared projects that wait for a removal: their owner's
/// device has not finished one, or this device lacks the new key after one.
#[cfg(feature = "sharing")]
fn waiting_streams(
    store: &Store,
    outcome: &SyncOutcome,
) -> Result<Vec<(tracker_core::ProjectId, bool)>, SyncError> {
    let shared = store.shared_projects()?;
    let mut waiting = Vec::new();
    for (stream, error) in &outcome.pull.faults {
        let Some(project) = shared
            .iter()
            .find(|shared| shared.stream == *stream.as_bytes())
            .map(|shared| shared.project)
        else {
            continue;
        };
        match error {
            SyncError::RemovalInProgress => waiting.push((project, false)),
            SyncError::Keyring(_) if outcome.sharing.waiting_for_keys.contains(&project) => {
                waiting.push((project, true));
            }
            _ => {}
        }
    }
    Ok(waiting)
}

/// Whether every stream that stopped waits for a removal, so the rest of
/// the sync succeeded.
#[cfg(feature = "sharing")]
fn waits_only(store: &Store, outcome: &SyncOutcome) -> Result<bool, SyncError> {
    Ok(waiting_streams(store, outcome)?.len() == outcome.pull.faults.len())
}

/// A removal that waits, in words for the person at this device, or `None`:
/// one of this account's own that did not go on, a key update that failed
/// its checks, a project waiting for its owner's new key, or one whose
/// owner has not finished a removal. With `true` for the last two, which
/// only wait.
#[cfg(feature = "sharing")]
fn removal_message(
    store: &Store,
    outcome: &SyncOutcome,
) -> Result<Option<(String, bool)>, SyncError> {
    let sharing = &outcome.sharing;
    let view = store.load_summary()?;
    let name = |project: &tracker_core::ProjectId| {
        view.projects
            .get(project)
            .map_or_else(|| format!("project {project}"), |found| found.name.clone())
    };
    if let Some((project, error)) = sharing.unfinished_removals.first() {
        let from = project
            .as_ref()
            .map(name)
            .unwrap_or_else(|| "a project".to_owned());
        return Ok(Some((
            format!(
                "removing a person from {from} did not finish: {error}; the next sync tries again"
            ),
            false,
        )));
    }
    if let Some((_, fault)) = sharing.key_update_faults.first() {
        return Ok(Some((
            format!(
                "a new key for a shared project failed its checks and was not applied: {fault}; the relay may be at fault, so tell whoever runs it"
            ),
            false,
        )));
    }
    if let Some((project, error)) = sharing.unfinished_device_cuts.first() {
        return Ok(Some((
            unfinished_device_cut(store, *project, error)?,
            false,
        )));
    }
    if let Some((account, error)) = sharing.device_list_faults.first() {
        let whose = person(store, *account)?;
        let message = match error {
            SyncError::UpgradeNeeded(_) => format!(
                "the device list of {whose} has a record that this version of Tracker does not know, so it is read only up to there; upgrade tracker"
            ),
            error => format!(
                "the device list of {whose} cannot be read: {error}; their devices count as this device last read them, and the relay may be at fault, so tell whoever runs it"
            ),
        };
        return Ok(Some((message, false)));
    }
    let mut waiting = sharing.waiting_for_keys.clone();
    let mut stalled = Vec::new();
    for (project, keys) in waiting_streams(store, outcome)? {
        if !keys && !stalled.contains(&project) {
            stalled.push(project);
        } else if keys && !waiting.contains(&project) {
            waiting.push(project);
        }
    }
    let names = |projects: &[tracker_core::ProjectId]| {
        projects.iter().map(name).collect::<Vec<_>>().join(", ")
    };
    if !waiting.is_empty() {
        let (verb, key) = if waiting.len() == 1 {
            ("waits", "the new key from its owner")
        } else {
            ("wait", "new keys from their owners")
        };
        return Ok(Some((
            format!(
                "{} {verb} for {key}, after a person was removed; it syncs again once the owner's device has synced, and if it still waits, the owner can run tracker sync repair to send the key again",
                names(&waiting)
            ),
            true,
        )));
    }
    if !stalled.is_empty() {
        return Ok(Some((
            format!(
                "{}: its owner's removal of a person is not finished; its changes wait until the owner's device finishes it",
                names(&stalled)
            ),
            true,
        )));
    }
    Ok(None)
}

/// A project's name as commands say it.
#[cfg(feature = "sharing")]
fn project_name(store: &Store, project: tracker_core::ProjectId) -> Result<String, SyncError> {
    Ok(store
        .load_summary()?
        .projects
        .get(&project)
        .map_or_else(|| format!("project {project}"), |found| found.name.clone()))
}

/// A person as sharing commands name them: the name they say in a shared
/// project, else the start of their share code.
#[cfg(feature = "sharing")]
fn person(store: &Store, account: tracker_core::SyncAccountId) -> Result<String, SyncError> {
    let view = store.load_summary()?;
    let named = store
        .shared_people()?
        .into_iter()
        .filter(|person| person.account == account)
        .find_map(|person| {
            view.people
                .get(&(person.project, person.person))
                .and_then(|person| person.name.clone())
                .filter(|name| !name.is_empty())
        });
    Ok(named.unwrap_or_else(|| {
        let letters = account.share_code_letters();
        format!("tracker-share-1-{}-{}…", &letters[..5], &letters[5..10])
    }))
}

/// A removed device of this account that `project`'s roster holds no
/// device cut for, as `tracker sync devices` names it.
#[cfg(feature = "sharing")]
fn uncut_own_devices(
    store: &Store,
    project: tracker_core::ProjectId,
) -> Result<Vec<String>, SyncError> {
    let Some(enrollment) = store.enrollment()? else {
        return Ok(Vec::new());
    };
    let me = tracker_core::SyncAccountId::from_bytes(enrollment.account_id);
    let Some(shared) = store
        .shared_projects()?
        .into_iter()
        .find(|shared| shared.project == project)
    else {
        return Ok(Vec::new());
    };
    let cut: Vec<_> = store
        .roster_entries(shared.owner, &shared.stream)?
        .into_iter()
        .filter_map(|entry| match entry.record {
            tracker_store::RosterRecord::DeviceCut {
                account, device, ..
            } if account == me => Some(device),
            _ => None,
        })
        .collect();
    let mut listed = Vec::new();
    let mut gone = Vec::new();
    for entry in store.device_list_entries(me)? {
        match entry.record {
            tracker_store::DeviceListRecord::Add { device, .. } => listed.push(device),
            tracker_store::DeviceListRecord::Remove { device, .. } => gone.push(device),
            _ => {}
        }
    }
    let shorts = tracker_core::DeviceId::short_ids(&listed);
    let names = store.device_names()?;
    Ok(gone
        .into_iter()
        .filter(|device| !cut.contains(device))
        .map(|device| {
            let short = listed
                .iter()
                .position(|listed| *listed == device)
                .map_or_else(|| device.to_simple_string(), |at| shorts[at].clone());
            names
                .get(&device)
                .map_or_else(|| short.clone(), |name| format!("{name} ({short})"))
        })
        .collect())
}

/// Projects of other people that still count what a device this account
/// removed signs, until their owner's device has synced, or `None`.
#[cfg(feature = "sharing")]
fn device_cut_wait(
    store: &Store,
    projects: &[tracker_core::ProjectId],
) -> Result<Option<String>, SyncError> {
    let Some(first) = projects.first() else {
        return Ok(None);
    };
    let mut names = Vec::new();
    for project in projects {
        names.push(project_name(store, *project)?);
    }
    let devices = uncut_own_devices(store, *first)?;
    let removed = match devices.as_slice() {
        [] => "a device".to_owned(),
        [device] => device.clone(),
        devices => devices.join(", "),
    };
    let (verb, owner, synced, it) = if projects.len() == 1 {
        (
            "waits",
            "its owner's device",
            "the owner's device has synced",
            "it still accepts",
        )
    } else {
        (
            "wait",
            "their owners' devices",
            "their owners' devices have synced",
            "they still accept",
        )
    };
    let that = if devices.len() > 1 {
        "those devices"
    } else {
        "that device"
    };
    Ok(Some(format!(
        "{} {verb} for {owner}, after you removed {removed}: until {synced}, {it} changes signed by {that}",
        names.join(", ")
    )))
}

/// A device cut that this account's device, as the project's owner, did
/// not write, in words for the person at this device.
#[cfg(feature = "sharing")]
fn unfinished_device_cut(
    store: &Store,
    project: tracker_core::ProjectId,
    error: &crate::SharingError,
) -> Result<String, SyncError> {
    let name = project_name(store, project)?;
    Ok(match error {
        crate::SharingError::DeviceCutTooLarge { count, limit } => format!(
            "a device removed from a person's account signed {count} changes in {name}, more than the {limit} the relay accepts, so {name} still accepts changes signed by that device; the relay's operator can raise TRACKER_SERVER_MAX_CUT_DIGESTS, and the next sync tries again"
        ),
        error => format!(
            "making a removed device's changes stop counting in {name} did not finish: {error}; until it does, {name} still accepts changes signed by that device, and the next sync tries again"
        ),
    })
}

/// A stream that stopped, in words for the person at this device. Also
/// what `tracker sync now` says for one.
pub fn stream_fault_message(
    store: &Store,
    stream: &tracker_proto::StreamId,
    error: &SyncError,
) -> Result<String, SyncError> {
    #[cfg(feature = "sharing")]
    if matches!(error, SyncError::DeviceCutUnreadable)
        && let Some(shared) = store
            .shared_projects()?
            .into_iter()
            .find(|shared| shared.stream == *stream.as_bytes())
    {
        return Ok(format!(
            "{}: its changes wait, because the relay does not serve the list of which changes of a removed device count there; the relay may be at fault, so tell whoever runs it",
            project_name(store, shared.project)?
        ));
    }
    #[cfg(not(feature = "sharing"))]
    let _ = store;
    Ok(format!("stream {stream}: {error}"))
}

/// Keyring records kept and not applied, or `None` if there are none.
#[cfg(feature = "sharing")]
fn skipped_message(sharing: &crate::SharingReport) -> Option<String> {
    match sharing.skipped_records.len() {
        0 => None,
        1 => Some(
            "1 keyring record from a newer version of Tracker is kept but not applied; upgrade tracker"
                .to_owned(),
        ),
        count => Some(format!(
            "{count} keyring records from a newer version of Tracker are kept but not applied; upgrade tracker"
        )),
    }
}

#[derive(Debug, Clone)]
pub struct DaemonSettings {
    /// How often to sync when nothing else wakes the daemon; the config key
    /// `sync_poll_seconds`.
    pub poll: Duration,
    /// How often to look for changes made by other processes.
    pub check: Duration,
    /// The configured display name, as `sync_once` takes it. A daemon
    /// started before the name changed is restarted to read it.
    pub name: Option<String>,
}

impl DaemonSettings {
    pub fn new(poll: Duration, name: Option<String>) -> Self {
        Self {
            poll,
            check: Duration::from_secs(1),
            name,
        }
    }
}

/// Syncs at start, after another process changes the store, and every poll
/// interval, until `stop` is set. Every sync's result goes to `report`; being
/// offline or failing does not stop the loop. After a rate-limited sync it
/// waits as long as the relay asks, and records a failure only if the retry is
/// limited too. It ends without error if the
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
    // Kept across syncs: signing in each time would soon reach the relay's
    // limit on challenges (TRK-196).
    let mut session = None;
    let mut limited_until: Option<Instant> = None;
    while !stop.load(Ordering::SeqCst) {
        // A store deleted under it, as a test's temporary one, ends the daemon.
        if !store.path().exists() {
            return Ok(());
        }
        // Only other connections change data_version, so the daemon's own
        // pulls do not wake it.
        let version = store.data_version()?;
        let due = match limited_until {
            Some(until) => Instant::now() >= until,
            None => woken || seen != Some(version) || Instant::now() >= next_poll,
        };
        if due {
            woken = false;
            // This sync covers every change whose wake has already arrived.
            while wake.try_recv().is_ok() {}
            seen = Some(version);
            let now = now_ms();
            let result = sync(
                store,
                transport,
                secrets,
                &mut OsRandom,
                now,
                settings.name.as_deref(),
                &mut session,
            );
            let wait = rate_limit_wait(&result);
            if wait.is_none() || limited_until.is_some() {
                record(store, &result, now)?;
            }
            limited_until = wait.map(|wait| Instant::now() + wait);
            match &result {
                Err(SyncError::NotEnrolled) => return Ok(()),
                Err(SyncError::SecretsMissing) => return result.map(|_| ()),
                _ => report(&result),
            }
            next_poll = Instant::now() + settings.poll;
        }
        let check = limited_until.map_or(settings.check, |until| {
            settings
                .check
                .min(until.saturating_duration_since(Instant::now()))
        });
        match wake.recv_timeout(check) {
            Ok(()) => woken = true,
            Err(RecvTimeoutError::Timeout) => {}
            // Nothing can wake it; just wait for the next check.
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(check),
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

#[cfg(all(test, feature = "sharing"))]
mod tests {
    use super::{SyncOutcome, record};

    /// Like a change too large to send, a keyring record kept for a newer
    /// version stays in the status after an otherwise successful sync, so
    /// that every command's warning line names it.
    #[test]
    fn skipped_keyring_records_stay_in_the_status() {
        let home = tempfile::tempdir().expect("home");
        let mut store =
            tracker_store::Store::open(home.path().join("tracker.sqlite3")).expect("store");
        let mut outcome = SyncOutcome::default();
        outcome
            .sharing
            .skipped_records
            .push(crate::SkippedRecord::UnknownMembershipState {
                project: [1; 16],
                state: 9,
            });

        record(&mut store, &Ok(outcome), 1_000).expect("record");

        let status = store.sync_status().expect("status");
        assert_eq!(status.last_success, Some(1_000));
        let error = status.last_error.expect("kept in the status");
        assert!(error.contains("newer version"), "{error}");
        record(&mut store, &Ok(SyncOutcome::default()), 2_000).expect("record");
        assert_eq!(store.sync_status().expect("status").last_error, None);
    }

    /// An op this account may not write is not sent; the status says so,
    /// and how to bring this device back in line with the others.
    #[test]
    fn refused_ops_stay_in_the_status_with_how_to_recover() {
        let home = tempfile::tempdir().expect("home");
        let mut store =
            tracker_store::Store::open(home.path().join("tracker.sqlite3")).expect("store");
        let mut outcome = SyncOutcome::default();
        outcome.push.refused = vec![
            tracker_core::OpId::from_bytes([1; 16]),
            tracker_core::OpId::from_bytes([2; 16]),
        ];

        record(&mut store, &Ok(outcome), 1_000).expect("record");

        let status = store.sync_status().expect("status");
        assert_eq!(status.last_success, Some(1_000));
        let error = status.last_error.expect("kept in the status");
        assert!(error.starts_with("2 changes"), "{error}");
        assert!(error.contains("only the project's owner"), "{error}");
        assert!(error.contains("ask the owner"), "{error}");
    }

    #[allow(clippy::expect_used)]
    fn store() -> (tempfile::TempDir, tracker_store::Store) {
        let home = tempfile::tempdir().expect("home");
        let store = tracker_store::Store::open(home.path().join("tracker.sqlite3")).expect("store");
        (home, store)
    }

    /// Projects of other people that still count what a removed device
    /// signs are a wait, not a failure: nothing stops for them.
    #[test]
    fn projects_waiting_for_their_owners_devices_are_a_wait() {
        let (_home, mut store) = store();
        let mut outcome = SyncOutcome::default();
        outcome.sharing.waiting_for_device_cuts = vec![
            tracker_core::ProjectId::from_bytes([1; 16]),
            tracker_core::ProjectId::from_bytes([2; 16]),
        ];

        record(&mut store, &Ok(outcome), 1_000).expect("record");

        let status = store.sync_status().expect("status");
        assert_eq!(status.last_success, Some(1_000));
        assert_eq!(status.last_error, None);
        let waiting = status.waiting.expect("a wait");
        assert!(
            waiting.contains(" wait for their owners' devices, after you removed a device: until their owners' devices have synced, they still accept changes signed by that device"),
            "{waiting}"
        );
        record(&mut store, &Ok(SyncOutcome::default()), 2_000).expect("record");
        assert_eq!(store.sync_status().expect("status").waiting, None);
    }

    /// A device cut over the relay's limit names the setting that raises it.
    #[test]
    fn a_device_cut_over_the_relay_s_limit_names_the_setting() {
        let (_home, mut store) = store();
        let mut outcome = SyncOutcome::default();
        outcome.sharing.unfinished_device_cuts = vec![(
            tracker_core::ProjectId::from_bytes([1; 16]),
            crate::SharingError::DeviceCutTooLarge { count: 4, limit: 3 },
        )];

        record(&mut store, &Ok(outcome), 1_000).expect("record");

        let error = store
            .sync_status()
            .expect("status")
            .last_error
            .expect("a failure");
        assert!(
            error.starts_with(
                "a device removed from a person's account signed 4 changes in project "
            ),
            "{error}"
        );
        assert!(
            error.contains("more than the 3 the relay accepts"),
            "{error}"
        );
        assert!(error.contains("TRACKER_SERVER_MAX_CUT_DIGESTS"), "{error}");
    }

    /// A device cut that the relay kept asking to build again says so, not
    /// that another sync is running, and that the next sync tries again.
    #[test]
    fn a_device_cut_that_kept_racing_says_what_happened() {
        let (_home, mut store) = store();
        let mut outcome = SyncOutcome::default();
        outcome.sharing.unfinished_device_cuts = vec![(
            tracker_core::ProjectId::from_bytes([1; 16]),
            crate::SharingError::DeviceCutRaced,
        )];

        record(&mut store, &Ok(outcome), 1_000).expect("record");

        let error = store
            .sync_status()
            .expect("status")
            .last_error
            .expect("a failure");
        assert!(
            error.starts_with("making a removed device's changes stop counting in project "),
            "{error}"
        );
        assert!(
            error.contains(
                "did not finish: the project's stream kept changing while a removed device's cut was built, and the relay kept asking for its manifest to be built again;"
            ),
            "{error}"
        );
        assert!(error.ends_with("the next sync tries again"), "{error}");
    }

    /// Another person's device list that stops reading says whether to
    /// upgrade or to tell whoever runs the relay.
    #[test]
    fn a_device_list_fault_says_what_to_do() {
        let account = tracker_core::SyncAccountId::from_bytes([7; 32]);
        for (fault, expected) in [
            (
                crate::SyncError::UpgradeNeeded("a new record".to_owned()),
                "that this version of Tracker does not know, so it is read only up to there; upgrade tracker",
            ),
            (
                crate::SyncError::RelayFault("pages do not fit".to_owned()),
                "cannot be read: ",
            ),
        ] {
            let (_home, mut store) = store();
            let mut outcome = SyncOutcome::default();
            outcome.sharing.device_list_faults = vec![(account, fault)];

            record(&mut store, &Ok(outcome), 1_000).expect("record");

            let error = store
                .sync_status()
                .expect("status")
                .last_error
                .expect("a failure");
            assert!(
                error.starts_with("the device list of tracker-share-1-"),
                "{error}"
            );
            assert!(error.contains(expected), "{error}");
        }
    }

    /// A stream that is not a shared project's keeps the engine's words.
    #[test]
    fn a_stream_fault_outside_shared_projects_names_the_stream() {
        let (_home, store) = store();
        let stream = tracker_proto::StreamId::from_bytes([3; 32]);

        let message =
            super::stream_fault_message(&store, &stream, &crate::SyncError::DeviceCutUnreadable)
                .expect("message");

        assert_eq!(
            message,
            format!("stream {stream}: {}", crate::SyncError::DeviceCutUnreadable)
        );
    }
}
