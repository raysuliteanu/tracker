//! `tracker sync`: enrolling this store with a relay.

use std::io::{BufRead as _, IsTerminal as _};

use anyhow::Context as _;
use tracker_app::devices::{self as device_list, OwnState};
use tracker_store::{EnrollmentState, OwnDeviceState, StorePaths};
use tracker_sync::{
    Enroll, FileSecretStore, HttpTransport, InviteCode, Origin, OsRandom, OsSecretStore,
    RecoveryPhrase, SecretBackend, SecretStore, SyncEngine, SyncError, create_account,
    join_account, sync_once,
};

use crate::{
    app::print_json,
    cli::SyncEnableArgs,
    context::{Context, now_ms},
    error::AppError,
    output::ResultData,
};

/// What joining with the phrase does on a store that is already enrolled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rejoin {
    /// The device list removed or retired this device: it becomes a new one.
    NewDevice,
    /// A join stopped before this device's list entry: it finishes.
    Finish,
    /// The account has no device list: joining again creates it.
    CreateList,
}

const LOSS_WARNING: &str = "Write this phrase down and keep it safe. It is shown only now. \
If you lose it and every enrolled device, your synced data cannot be recovered.";

pub fn command(command: crate::cli::SyncCommand, json: bool) -> anyhow::Result<()> {
    use crate::cli::SyncCommand;
    match command {
        SyncCommand::Enable(args) => enable(args, json),
        SyncCommand::Now => now(json),
        SyncCommand::Status => status(json),
        SyncCommand::Repair(args) => repair(args, json),
        SyncCommand::Accept => accept(json),
        SyncCommand::Disable => disable(json),
        SyncCommand::Devices(args) => crate::devices::command(args, json),
    }
}

pub fn enable(args: SyncEnableArgs, json: bool) -> anyhow::Result<()> {
    let origin: Origin = args.relay.parse().map_err(|_| {
        AppError::usage("--relay must be an HTTPS origin such as https://relay.example")
    })?;
    let backend = match &args.secret_store {
        Some(name) => name
            .parse()
            .map_err(|_| AppError::usage("--secret-store must be os or file"))?,
        None => SecretBackend::platform_default(),
    };
    if args.phrase_stdin && !args.join && !args.resume {
        return Err(AppError::usage("--phrase-stdin needs --join or --resume").into());
    }
    let invite = args
        .invite
        .as_deref()
        .map(str::parse::<InviteCode>)
        .transpose()
        .map_err(|_| AppError::usage("--invite is not a valid invite code"))?;
    let paths = StorePaths::discover().context("discover Tracker paths")?;
    let mut context = Context::open()?;
    let transport = transport(&origin)?;
    let rejoin = match context.store.enrollment()? {
        Some(enrollment) => {
            let rejoin = rejoin(&context, &enrollment, &origin, &args, &transport)?;
            match enrollment.state {
                _ if rejoin.is_some() => {}
                EnrollmentState::Disabled => {
                    return re_enable(&paths, context, &origin, &args, json);
                }
                EnrollmentState::Enrolled => {
                    return Err(AppError::conflict("this store is already enrolled in sync").into());
                }
                // Another new account would conflict with the unfinished one.
                EnrollmentState::Registering if !args.join && !args.resume => {
                    return Err(AppError::conflict(format!(
                        "an earlier tracker sync enable did not finish; run tracker sync enable --relay {} --resume and enter the recovery phrase it showed",
                        origin.as_str()
                    ))
                    .into());
                }
                EnrollmentState::Registering => {}
            }
            rejoin
        }
        None => None,
    };
    let secrets = secret_store(&paths, backend);
    let mut random = OsRandom;
    let new_account = !args.join && !args.resume;
    let phrase = if new_account {
        // The first device's Inbox becomes the account's.
        context.ensure_inbox()?;
        let phrase = RecoveryPhrase::generate(&mut random).context("generate a recovery phrase")?;
        // Shown before the relay is contacted, so an account never exists
        // whose phrase nobody saw.
        show_new_phrase(&phrase, &origin, json)?;
        phrase
    } else {
        read_phrase(args.phrase_stdin)?
    };
    let enroll = Enroll {
        relay: origin.clone(),
        phrase: &phrase,
        invite_code: invite,
        secrets: secrets.as_ref(),
        backend,
    };
    let store = &mut context.store;
    let enrolled = if args.join {
        join_account(store, &transport, &mut random, enroll)
    } else {
        create_account(store, &transport, &mut random, enroll)
    };
    enrolled.map_err(enroll_error)?;
    let name = crate::config::Config::load(&paths)?.name;
    let outcome = sync_once(
        store,
        &transport,
        secrets.as_ref(),
        &mut random,
        now_ms()?,
        name.as_deref(),
    )
    .context("enrolled, but the first sync failed; it will be retried")?;
    let renamed_inbox = outcome
        .adoption
        .and_then(|adoption| adoption.renamed.into_iter().next())
        .map(|(_, name)| name);

    if json {
        // A new account's document went out with its phrase already.
        if new_account {
            return Ok(());
        }
        return print_json(ResultData::SyncEnabled {
            relay: origin.as_str().to_owned(),
            joined: args.join,
            phrase: None,
            renamed_inbox,
        });
    }
    match rejoin {
        Some(Rejoin::NewDevice) => outln!(
            "joined the sync account at {} as a new device",
            origin.as_str()
        )?,
        Some(Rejoin::Finish) => {
            outln!("finished adding this device to the account's device list")?;
        }
        Some(Rejoin::CreateList) => {
            outln!("created the account's device list, with this device on it")?;
        }
        None if new_account => outln!("created a sync account at {}", origin.as_str())?,
        None if args.join => outln!("joined the sync account at {}", origin.as_str())?,
        None => outln!("finished enrolling with {}", origin.as_str())?,
    }
    if let Some(name) = renamed_inbox {
        outln!()?;
        outln!(
            "This device's own Inbox is now the project \"{name}\". To move its open tasks into the account's Inbox:"
        )?;
        outln!()?;
        outln!("  tracker move --all-from '{name}' --project Inbox")?;
    }
    Ok(())
}

/// Shows a new account's phrase and the loss warning, and flushes it.
fn show_new_phrase(phrase: &RecoveryPhrase, origin: &Origin, json: bool) -> anyhow::Result<()> {
    use std::io::Write as _;

    let shown = phrase.reveal();
    if json {
        print_json(ResultData::SyncEnabled {
            relay: origin.as_str().to_owned(),
            joined: false,
            phrase: Some(shown.as_str().to_owned()),
            renamed_inbox: None,
        })?;
    } else {
        outln!("Recovery phrase for your new sync account:")?;
        outln!()?;
        outln!("  {}", shown.as_str())?;
        outln!()?;
        outln!("{LOSS_WARNING}")?;
        outln!()?;
    }
    std::io::stdout()
        .flush()
        .context("show the recovery phrase")
}

/// Whether `--join` joins an enrolled store again, and how. Plain enabling
/// is refused for a store whose device the list removed or retired: it can
/// sync again only as a new device, with the phrase.
fn rejoin(
    context: &Context,
    enrollment: &tracker_store::Enrollment,
    origin: &Origin,
    args: &SyncEnableArgs,
    transport: &HttpTransport,
) -> anyhow::Result<Option<Rejoin>> {
    let relay = &enrollment.relay;
    match device_list::own_state(&context.store)? {
        Some(own @ (OwnState::Removed { .. } | OwnState::Retired { .. })) => {
            if !args.join {
                said_own_state();
                return Err(
                    AppError::conflict(format!("{}; {}", own.message(), own.fix(relay))).into(),
                );
            }
            if relay != origin.as_str() {
                return Err(AppError::conflict(format!(
                    "this store was enrolled with {relay}; join with tracker sync enable --relay {relay} --join"
                ))
                .into());
            }
            Ok(Some(Rejoin::NewDevice))
        }
        Some(OwnState::NotListed) if args.join => Ok(Some(Rejoin::Finish)),
        None if args.join
            && enrollment.state == EnrollmentState::Enrolled
            && relay == origin.as_str()
            && context.store.own_device_state()?.is_none() =>
        {
            let info = tracker_sync::relay_info(transport)
                .map_err(|error| AppError::Sync(error.to_string()))?;
            Ok(info.device_list.then_some(Rejoin::CreateList))
        }
        _ => Ok(None),
    }
}

/// Turns sync back on for the same relay and account, keeping keys, cursors
/// and pending changes. Moving to another relay is `tracker sync repair`.
fn re_enable(
    paths: &StorePaths,
    mut context: Context,
    origin: &Origin,
    args: &SyncEnableArgs,
    json: bool,
) -> anyhow::Result<()> {
    let enrollment = context
        .store
        .enrollment()?
        .context("the enrollment was just read")?;
    if enrollment.relay != origin.as_str() || args.join {
        return Err(AppError::conflict(format!(
            "this store was enrolled with {}; re-enable sync with tracker sync enable --relay {}",
            enrollment.relay, enrollment.relay
        ))
        .into());
    }
    context
        .store
        .set_enrollment_state(EnrollmentState::Enrolled)?;
    let (pushed, _) = sync_recorded(paths, &mut context, &enrollment)
        .context("sync is enabled again, but the first sync failed; it will be retried")?;
    if json {
        return print_json(ResultData::Message {
            message: format!("re-enabled sync with {}", origin.as_str()),
            repair: None,
        });
    }
    outln!(
        "re-enabled sync with {}; pushed {pushed} pending changes",
        origin.as_str()
    )?;
    Ok(())
}

pub fn disable(json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let enrolled = context
        .store
        .enrollment()?
        .is_some_and(|enrollment| enrollment.state == EnrollmentState::Enrolled);
    if !enrolled {
        return Err(AppError::usage("sync is not enabled").into());
    }
    context
        .store
        .set_enrollment_state(EnrollmentState::Disabled)?;
    let message = "disabled sync; local data and pending changes are kept, and tracker sync enable turns it back on";
    if json {
        return print_json(ResultData::Message {
            message: message.to_owned(),
            repair: None,
        });
    }
    outln!("{message}")?;
    Ok(())
}

pub fn status(json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let enrollment = context.store.enrollment()?;
    let state = match enrollment.as_ref().map(|enrollment| enrollment.state) {
        None => "never_enabled",
        Some(EnrollmentState::Registering) => "enrolling",
        Some(EnrollmentState::Enrolled) => "enabled",
        Some(EnrollmentState::Disabled) => "disabled",
    };
    let recorded = context.store.sync_status()?;
    let (pending, quarantined, rejected) = context.store.sync_counts()?;
    let last_success = recorded
        .last_success
        .map(|ms| {
            jiff::Timestamp::from_millisecond(i64::try_from(ms).unwrap_or(i64::MAX))
                .map(|time| time.to_string())
        })
        .transpose()
        .context("the recorded sync time is out of range")?;
    let (device_state, device_since) = match context.store.own_device_state()? {
        None => (None, None),
        Some(OwnDeviceState::Live) => (Some("live"), None),
        Some(OwnDeviceState::NotListed) => (Some("not_listed"), None),
        Some(OwnDeviceState::Retired { time, .. }) => (Some("retired"), Some(time)),
        Some(OwnDeviceState::Removed { time, .. }) => (Some("removed"), Some(time)),
    };
    let own = device_list::own_state(&context.store)?;
    let waiting_removals: Vec<device_list::Row> = match &enrollment {
        Some(enrollment) => stored_rows(&context.store, enrollment)?
            .into_iter()
            .filter(|row| row.removal_waiting)
            .collect(),
        None => Vec::new(),
    };
    let relay = enrollment.map(|enrollment| enrollment.relay);
    if own.is_some() {
        said_own_state();
    }
    if json {
        return print_json(ResultData::SyncStatus {
            state: state.to_owned(),
            relay,
            last_success,
            last_error: recorded.last_error,
            waiting: recorded.waiting,
            pending,
            quarantined,
            rejected,
            device_state: device_state.map(str::to_owned),
            device_state_since: device_since.and_then(device_list::rfc3339),
            device_removals_waiting: waiting_removals
                .iter()
                .map(|row| row.id.to_string())
                .collect(),
        });
    }
    outln!("sync: {}", state.replace('_', " "))?;
    if let Some(relay) = &relay {
        outln!("relay: {relay}")?;
    }
    if let (Some(own), Some(relay)) = (own, &relay) {
        let what = match own {
            OwnState::Removed { time } => format!(
                "removed from your account on {}; its tasks stay here and no longer sync",
                device_list::date(time)
            ),
            OwnState::Retired { time } => format!(
                "retired from your account on {}; its tasks stay here and no longer sync",
                device_list::date(time)
            ),
            OwnState::NotListed => {
                "enrolled, but not on the account's device list, so it does not sync".to_owned()
            }
        };
        outln!("this device: {what}")?;
        outln!("{}", own.fix(relay))?;
    }
    for row in &waiting_removals {
        outln!("{}", crate::devices::waiting_line(row))?;
    }
    let local_success = recorded
        .last_success
        .map(tracker_app::format_timestamp)
        .transpose()?;
    outln!(
        "last success: {}",
        local_success.as_deref().unwrap_or("never")
    )?;
    outln!("pending: {pending}")?;
    if quarantined > 0 {
        outln!("quarantined: {quarantined} (from a device whose clock is more than a day ahead)")?;
    }
    if rejected > 0 {
        outln!("rejected: {rejected} (kept, but cannot be applied)")?;
    }
    // The "this device" line says it already, after a removal or retirement.
    let left = matches!(
        own,
        Some(OwnState::Removed { .. } | OwnState::Retired { .. })
    );
    if let Some(error) = recorded.last_error.filter(|_| !left) {
        outln!("last error: {error}")?;
    }
    if let Some(waiting) = recorded.waiting {
        outln!("waiting: {waiting}")?;
    }
    Ok(())
}

pub fn accept(json: bool) -> anyhow::Result<()> {
    let mut context = Context::open()?;
    let applied = context.store.accept_quarantined()?;
    let message = format!(
        "applied {applied} held changes on this device; until their time comes, \
         a local edit that they would override is refused"
    );
    if json {
        return print_json(ResultData::Message {
            message,
            repair: None,
        });
    }
    outln!("{message}")?;
    Ok(())
}

/// How long sync may go without a success, with changes pending, before
/// being offline counts as a failure (S-13).
const OFFLINE_LIMIT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// One line naming why sync needs attention, if it does (AC-29). It reads
/// only the local store, so it never slows a command down (S-12).
pub fn warning() -> Option<String> {
    let paths = StorePaths::discover().ok()?;
    // Read-only and never migrating: this runs after every command, including
    // ones such as help that do not otherwise touch the store.
    let store = tracker_store::Store::peek(paths.database()).ok()??;
    let enrollment = store.enrollment().ok()??;
    // Before the state check: the removal turned sync off.
    if let Some(removed) = own_removal_warning(&store, &paths, &enrollment.relay) {
        return Some(removed);
    }
    if enrollment.state != EnrollmentState::Enrolled {
        return None;
    }
    if let Some(removed) = removed_warning(&store, &paths) {
        return Some(removed);
    }
    if let Ok(Some(own)) = device_list::own_state(&store) {
        return Some(format!(
            "warning: {}; {}",
            own.message(),
            own.fix(&enrollment.relay)
        ));
    }
    let status = store.sync_status().ok()?;
    if let Some(error) = status.last_error {
        return Some(format!(
            "warning: sync is failing: {error}; run tracker sync status"
        ));
    }
    if let Some(waiting) = status.waiting {
        return Some(format!("warning: {waiting}"));
    }
    let unsupported = store.unsupported_op_count().ok()?;
    if unsupported > 0 {
        let (changes, verb) = if unsupported == 1 {
            ("change", "is")
        } else {
            ("changes", "are")
        };
        return Some(format!(
            "warning: {unsupported} {changes} from a newer version of Tracker {verb} kept but not applied; upgrade tracker"
        ));
    }
    if let Some(row) = stored_rows(&store, &enrollment)
        .ok()?
        .into_iter()
        .find(|row| row.removal_waiting)
    {
        return Some(format!(
            "warning: removing {} is not finished; run tracker sync now",
            row.label()
        ));
    }
    if let Some(warning) = sharing_warning(&store) {
        return Some(warning);
    }
    let (pending, _, _) = store.sync_counts().ok()?;
    let since = now_ms().ok()?.checked_sub(status.last_success?)?;
    (pending > 0 && since > OFFLINE_LIMIT_MS).then(|| {
        let days = since / (24 * 60 * 60 * 1000);
        let changes = if pending == 1 { "change" } else { "changes" };
        format!(
            "warning: sync has not succeeded for {days} days and {pending} {changes} are waiting; check the network, then run tracker sync now"
        )
    })
}

/// Set when this command said that the device list removed this device, as
/// `sync now`'s error or `sync status` does, so the warning line does not
/// say it again.
static OWN_REMOVAL_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Records that this command said this device's state on the device list.
pub(crate) fn said_own_state() {
    OWN_REMOVAL_SAID.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// That another device removed this one, said once, as the removed-project
/// warning is: by the first command after a sync, the daemon's included,
/// found it. A command that said it itself only marks it.
fn own_removal_warning(
    store: &tracker_store::Store,
    paths: &StorePaths,
    relay: &str,
) -> Option<String> {
    let Ok(Some(OwnDeviceState::Removed {
        time,
        reported: false,
        ..
    })) = store.own_device_state()
    else {
        return None;
    };
    tracker_store::Store::open(paths.database())
        .and_then(|store| store.mark_own_removal_reported())
        .ok()?;
    if OWN_REMOVAL_SAID.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let own = OwnState::Removed { time };
    Some(format!("warning: {}; {}", own.message(), own.fix(relay)))
}

/// That the owner of a project shared with me removed me, said once: the
/// first command after a sync learned of it shows it, then marks it shown
/// (sharing phase 2 design §5.6). Only then is the store opened to write,
/// and `peek` already found its schema this version's.
fn removed_warning(store: &tracker_store::Store, paths: &StorePaths) -> Option<String> {
    let removed = store
        .removed_projects()
        .ok()?
        .into_iter()
        .find(|removed| !removed.reported)?;
    let view = store.load_summary().ok()?;
    let project = view.projects.get(&removed.project);
    let name = project.map_or_else(|| removed.project.to_string(), |found| found.name.clone());
    let owner = project
        .and_then(|found| view.people.get(&(found.id, found.owner)))
        .and_then(|owner| owner.name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "its owner".to_owned());
    let unsent = store
        .outbox()
        .ok()?
        .iter()
        .filter(|entry| entry.op.project == removed.project)
        .count();
    let mut line = format!(
        "warning: you were removed from {name} by {owner}; its tasks stay on this device and no longer sync"
    );
    match unsent {
        0 => {}
        1 => line.push_str("; 1 change made here was never sent and stays here only"),
        n => line.push_str(&format!(
            "; {n} changes made here were never sent and stay here only"
        )),
    }
    tracker_store::Store::open(paths.database())
        .and_then(|store| {
            store.mark_removal_reported(removed.owner, &removed.stream, removed.index)
        })
        .ok()?;
    Some(line)
}

/// A removal from one of my projects that this device has not finished, an
/// invitation that waits for an answer, or a project shared with me that
/// does not show my name yet. Roster faults, keyring records kept for a
/// newer version and removals that wait are recorded as the sync's error,
/// so the line above names them.
fn sharing_warning(store: &tracker_store::Store) -> Option<String> {
    if let Some(removal) = store.outgoing_removals().ok()?.first() {
        let view = store.load_summary().ok()?;
        let project = view
            .projects
            .get(&removal.project)
            .map_or_else(|| removal.project.to_string(), |found| found.name.clone());
        let person = view
            .people
            .get(&(removal.project, removal.person))
            .and_then(|person| person.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "a person".to_owned());
        return Some(format!(
            "warning: removing {person} from {project} is not finished; run tracker sync now"
        ));
    }
    let waiting = store
        .incoming_invitations()
        .ok()?
        .iter()
        .filter(|invitation| invitation.state == tracker_store::IncomingState::Seen)
        .count();
    if waiting > 0 {
        let invitations = if waiting == 1 {
            "an invitation to a shared project waits"
        } else {
            "invitations to shared projects wait"
        };
        return Some(format!(
            "warning: {invitations} for an answer; run tracker share invites"
        ));
    }
    let shared = store.shared_projects().ok()?;
    if shared.is_empty() {
        return None;
    }
    let (me, _) = store.local_identity().ok()??;
    let view = store.load_summary().ok()?;
    let unsaid = shared
        .iter()
        .filter(|project| {
            project.role == tracker_store::SharedRole::Joined { left: false }
                && view.projects.contains_key(&project.project)
                && view
                    .people
                    .get(&(project.project, me))
                    .is_none_or(|person| person.accepted.is_none())
        })
        .count();
    (unsaid > 0).then(|| {
        let projects = if unsaid == 1 {
            "a project shared with you does"
        } else {
            "projects shared with you do"
        };
        format!(
            "warning: {projects} not show your name yet; set it with tracker config set name <name> if it is not set, then run tracker sync now"
        )
    })
}

/// The enrollment, if sync is enabled. A store whose device the list
/// removed or retired is told so, with exit code 5, as when a sync found it.
pub(crate) fn enrolled(context: &Context) -> anyhow::Result<tracker_store::Enrollment> {
    let enrollment = context.store.enrollment()?;
    match &enrollment {
        Some(enrollment) if enrollment.state == EnrollmentState::Enrolled => {
            return Ok(enrollment.clone());
        }
        Some(enrollment) => {
            if let Some(own @ (OwnState::Removed { .. } | OwnState::Retired { .. })) =
                device_list::own_state(&context.store)?
            {
                said_own_state();
                return Err(AppError::Sync(format!(
                    "{}; {}",
                    own.message(),
                    own.fix(&enrollment.relay)
                ))
                .into());
            }
        }
        None => {}
    }
    Err(AppError::usage("sync is not enabled; run tracker sync enable").into())
}

/// The account's devices as this store last verified them.
fn stored_rows(
    store: &tracker_store::Store,
    enrollment: &tracker_store::Enrollment,
) -> anyhow::Result<Vec<device_list::Row>> {
    let Some((_, me)) = store.local_identity()? else {
        return Ok(Vec::new());
    };
    let account = tracker_core::SyncAccountId::from_bytes(enrollment.account_id);
    Ok(device_list::rows(store, account, me, None)?.1)
}

/// The relay and secret store recorded at enrollment.
pub(crate) fn recorded(
    paths: &StorePaths,
    enrollment: &tracker_store::Enrollment,
) -> anyhow::Result<(Origin, Box<dyn SecretStore>)> {
    let origin: Origin = enrollment
        .relay
        .parse()
        .context("the recorded relay origin is invalid")?;
    let backend: SecretBackend = enrollment
        .secret_backend
        .parse()
        .context("the recorded secret store is unknown")?;
    Ok((origin, secret_store(paths, backend)))
}

/// Syncs an enrolled store once with its recorded relay and secret store.
fn sync_recorded(
    paths: &StorePaths,
    context: &mut Context,
    enrollment: &tracker_store::Enrollment,
) -> anyhow::Result<(usize, tracker_sync::SyncOutcome)> {
    let (origin, secrets) = recorded(paths, enrollment)?;
    let transport = transport(&origin)?;
    let name = crate::config::Config::load(paths)?.name;
    // The daemon may be syncing; wait for it rather than fail.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let result = sync_once(
            &mut context.store,
            &transport,
            secrets.as_ref(),
            &mut OsRandom,
            now_ms()?,
            name.as_deref(),
        );
        match result {
            Err(SyncError::Busy) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            result => {
                let outcome =
                    result.map_err(|error| crate::devices::failure(error, &enrollment.relay))?;
                return Ok((outcome.push.pushed, outcome));
            }
        }
    }
}

pub fn repair(args: crate::cli::SyncRepairArgs, json: bool) -> anyhow::Result<()> {
    let paths = StorePaths::discover().context("discover Tracker paths")?;
    let mut context = Context::open()?;
    let enrollment = enrolled(&context)?;
    let (recorded_origin, secrets) = recorded(&paths, &enrollment)?;
    let origin: Origin = match &args.relay {
        Some(relay) => relay.parse().map_err(|_| {
            AppError::usage("--relay must be an HTTPS origin such as https://relay.example")
        })?,
        None => recorded_origin.clone(),
    };
    let invite = args
        .invite
        .as_deref()
        .map(str::parse::<InviteCode>)
        .transpose()
        .map_err(|_| AppError::usage("--invite is not a valid invite code"))?;
    let moving = origin != recorded_origin;
    if moving {
        refuse_moving_shared(&context)?;
    }
    let transport = transport(&origin)?;
    // The daemon may be syncing; wait for it rather than fail.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    #[cfg_attr(not(feature = "sharing"), allow(clippy::let_unit_value))]
    let repaired = loop {
        let result = SyncEngine::open_at(
            &mut context.store,
            &transport,
            secrets.as_ref(),
            origin.clone(),
        )
        .and_then(|mut engine| run_repair(&mut engine, invite, now_ms().unwrap_or(0)));
        match result {
            Err(SyncError::Busy) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            #[cfg(feature = "sharing")]
            Err(SyncError::MoveRefused { .. }) => return refuse_moving_shared(&context),
            Err(
                error @ (SyncError::DeviceRemoved { .. }
                | SyncError::DeviceRetired { .. }
                | SyncError::DeviceNotListed),
            ) => return Err(crate::devices::failure(error, &enrollment.relay)),
            Err(SyncError::DeviceListNotKept) => {
                return Err(AppError::Sync(
                    "repair failed: the relay does not keep device lists, and this account has one, so repair cannot return it; whoever runs the relay must upgrade it, then run tracker sync repair again".to_owned(),
                )
                .into());
            }
            Err(SyncError::DeviceListRepair(stop)) => {
                return Err(device_list_stop(&context, &enrollment, stop)?);
            }
            result => {
                break result.map_err(|error| {
                    AppError::Sync(format!("repair failed: {error}; it is safe to run again"))
                })?;
            }
        }
    };
    if moving {
        // A running daemon still talks to the old relay.
        crate::daemon::restart_if_running(&paths)?;
    }
    let message = if moving {
        format!("moved sync to {}", origin.as_str())
    } else {
        format!("repaired sync with {}", origin.as_str())
    };
    #[cfg(feature = "sharing")]
    return shared_repair::print(&context, message, repaired, json);
    #[cfg(not(feature = "sharing"))]
    {
        let () = repaired;
        if json {
            return print_json(ResultData::Message {
                message,
                repair: None,
            });
        }
        outln!("{message}")?;
        Ok(())
    }
}

/// Why repair stopped at the account's device list, before the keyring and
/// the streams, in words for the person, with exit code 5.
fn device_list_stop(
    context: &Context,
    enrollment: &tracker_store::Enrollment,
    stop: tracker_sync::DeviceListRepairStop,
) -> anyhow::Result<anyhow::Error> {
    let rows = stored_rows(&context.store, enrollment)?;
    let device = |id: tracker_core::DeviceId| {
        rows.iter()
            .find(|row| row.id == id)
            .map_or_else(|| id.to_simple_string(), device_list::Row::label)
    };
    Ok(AppError::Sync(device_list_stop_message(stop, device)).into())
}

/// The words of [`device_list_stop`], with devices named by `device`.
fn device_list_stop_message(
    stop: tracker_sync::DeviceListRepairStop,
    device: impl Fn(tracker_core::DeviceId) -> String,
) -> String {
    use tracker_sync::DeviceListRepairStop as Stop;

    let why = match stop {
        Stop::Conflict { index } => format!(
            "the relay holds another entry {index} than the one this device verified, as when a device joins a restored relay before an existing device has repaired; nothing after it was restored, so tell whoever runs the relay"
        ),
        Stop::NoManifest { device: id, .. } => format!(
            "this device does not hold the list of changes that count from removed device {}, which the relay needs before its removal; run tracker sync repair on another device of the account",
            device(id)
        ),
        Stop::NotListed { device: id, .. } => format!(
            "the relay's list does not hold this device yet, and the removal of device {}, which comes first, needs the list of its changes that count, which only a device on the list may put back; run tracker sync repair on another device of the account first",
            device(id)
        ),
        Stop::RemovalRefused { device: id, .. } => format!(
            "the relay will not take back the removal of device {}: it holds changes that the device sent after the relay was restored. Your other devices keep refusing what it signs; tell whoever runs the relay",
            device(id)
        ),
        Stop::Refused { index } => format!(
            "the relay refuses entry {index}, which this device verified; the relay may be at fault, so tell whoever runs it"
        ),
    };
    format!("repair stopped at your account's device list: {why}")
}

/// Repairs, and with sharing returns the report and the rosters that name
/// the accounts in it.
#[cfg(feature = "sharing")]
fn run_repair(
    engine: &mut SyncEngine<'_, tracker_sync::HttpTransport>,
    invite: Option<InviteCode>,
    now: u64,
) -> Result<shared_repair::Repaired, SyncError> {
    let report = engine.repair_with_report(invite, &mut OsRandom, now)?;
    // A roster this store cannot read only leaves accounts unnamed.
    let rosters = report
        .projects
        .iter()
        .filter_map(|project| engine.roster(project.project).ok().flatten())
        .collect();
    Ok((report, rosters))
}

#[cfg(not(feature = "sharing"))]
fn run_repair(
    engine: &mut SyncEngine<'_, tracker_sync::HttpTransport>,
    invite: Option<InviteCode>,
    now: u64,
) -> Result<(), SyncError> {
    engine.repair(invite, &mut OsRandom, now)
}

/// Sharing needs every person on one relay in this version, so a store that
/// holds a shared project, as owner or member, does not move (sharing design
/// §6.6, "Moving to another relay").
fn refuse_moving_shared(context: &Context) -> anyhow::Result<()> {
    let shared = context.store.shared_projects()?;
    if shared.is_empty() {
        return Ok(());
    }
    let view = context.view()?;
    let names: Vec<String> = shared
        .iter()
        .map(|shared| {
            view.projects
                .get(&shared.project)
                .map_or_else(|| shared.project.to_string(), |found| found.name.clone())
        })
        .collect();
    Err(AppError::conflict(format!(
        "this store holds shared projects ({}), and the people they are shared with would be left on the old relay; moving to another relay is not possible while a project is shared",
        names.join(", ")
    ))
    .into())
}

pub fn now(json: bool) -> anyhow::Result<()> {
    let paths = StorePaths::discover().context("discover Tracker paths")?;
    let mut context = Context::open()?;
    let enrollment = enrolled(&context)?;
    let (_, outcome) = sync_recorded(&paths, &mut context, &enrollment)?;
    let waiting = waiting_streams(&context, &outcome)?;
    if let Some((stream, error)) = outcome
        .pull
        .faults
        .iter()
        .find(|(stream, _)| !waiting.contains(stream.as_bytes()))
    {
        let fault = tracker_sync::stream_fault_message(&context.store, stream, error)?;
        return Err(AppError::Sync(format!("sync failed for {fault}")).into());
    }
    let (pushed, pulled) = (
        outcome.push.pushed,
        outcome.pull.applied + outcome.pull.released,
    );
    let (quarantined, rejected) = (outcome.pull.quarantined, outcome.pull.rejected);
    let changes = &outcome.device_changes;
    if json {
        let ids = |devices: &[tracker_core::DeviceId]| {
            devices.iter().map(ToString::to_string).collect::<Vec<_>>()
        };
        return print_json(ResultData::Synced {
            pushed,
            pulled,
            quarantined,
            rejected,
            too_large: outcome.push.too_large.len(),
            devices_removed: ids(&changes.removed),
            device_removals_waiting: ids(&changes.waiting),
        });
    }
    outln!("synced: pushed {pushed}, pulled {pulled}")?;
    if !changes.removed.is_empty() || !changes.waiting.is_empty() {
        let rows = stored_rows(&context.store, &enrollment)?;
        for row in rows.iter().filter(|row| changes.removed.contains(&row.id)) {
            outln!("finished removing {}: it can no longer sync", row.label())?;
        }
        for row in rows.iter().filter(|row| changes.waiting.contains(&row.id)) {
            outln!("{}", crate::devices::waiting_line(row))?;
        }
    }
    if quarantined > 0 {
        outln!("held {quarantined} changes from a device whose clock is more than a day ahead")?;
    }
    if rejected > 0 {
        outln!("kept {rejected} records that cannot be applied")?;
    }
    if !outcome.push.too_large.is_empty() {
        outln!(
            "not sent, too large for the relay ({} bytes): {}",
            outcome.push.limit,
            too_large_items(&context, &outcome.push.too_large)?.join(", ")
        )?;
    }
    Ok(())
}

/// The streams that stopped only to wait for a removal: its owner's device
/// has not finished it, or the project's new key has not arrived. They are
/// not a failure of `sync now`; the warning line says what they wait for.
#[cfg(feature = "sharing")]
fn waiting_streams(
    context: &Context,
    outcome: &tracker_sync::SyncOutcome,
) -> anyhow::Result<Vec<[u8; 32]>> {
    let shared = context.store.shared_projects()?;
    Ok(outcome
        .pull
        .faults
        .iter()
        .filter(|(stream, error)| match error {
            SyncError::RemovalInProgress => true,
            SyncError::Keyring(_) => shared.iter().any(|shared| {
                shared.stream == *stream.as_bytes()
                    && outcome.sharing.waiting_for_keys.contains(&shared.project)
            }),
            _ => false,
        })
        .map(|(stream, _)| *stream.as_bytes())
        .collect())
}

#[cfg(not(feature = "sharing"))]
fn waiting_streams(
    _context: &Context,
    _outcome: &tracker_sync::SyncOutcome,
) -> anyhow::Result<Vec<[u8; 32]>> {
    Ok(Vec::new())
}

/// The phrase from one line of standard input, or a hidden prompt.
pub(crate) fn read_phrase(from_stdin: bool) -> anyhow::Result<RecoveryPhrase> {
    let text = if from_stdin {
        let mut line = zeroize::Zeroizing::new(String::new());
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .context("read the recovery phrase")?;
        line
    } else if std::io::stdin().is_terminal() {
        zeroize::Zeroizing::new(
            rpassword::prompt_password("Recovery phrase: ").context("read the recovery phrase")?,
        )
    } else {
        return Err(AppError::usage(
            "no terminal to ask for the recovery phrase; pass it on standard input with --phrase-stdin",
        )
        .into());
    };
    RecoveryPhrase::parse(text.trim()).map_err(|error| AppError::usage(error.to_string()).into())
}

/// Device keys for this store: a file next to the database, or an entry
/// named after the database in the operating system's credential store.
pub(crate) fn secret_store(paths: &StorePaths, backend: SecretBackend) -> Box<dyn SecretStore> {
    match backend {
        SecretBackend::File => {
            Box::new(FileSecretStore::new(paths.home().join("secrets"), "device"))
        }
        SecretBackend::Os => Box::new(OsSecretStore::new(&paths.database().display().to_string())),
    }
}

/// The relay connection. TRACKER_RELAY_URL connects through another address,
/// such as http:// to a relay on this machine; proofs still name the origin.
pub(crate) fn transport(origin: &Origin) -> anyhow::Result<HttpTransport> {
    let url = std::env::var("TRACKER_RELAY_URL").unwrap_or_else(|_| origin.as_str().to_owned());
    HttpTransport::new(&url).map_err(|error| AppError::usage(error.to_string()).into())
}

fn enroll_error(error: SyncError) -> anyhow::Error {
    match error {
        SyncError::AlreadyEnrolled => {
            AppError::conflict("this store is already enrolled in sync").into()
        }
        other => anyhow::Error::new(other).context("enroll this device"),
    }
}

/// The tasks and projects that unsent ops change, by name and title.
fn too_large_items(
    context: &Context,
    too_large: &[tracker_sync::TooLarge],
) -> anyhow::Result<Vec<String>> {
    let ops: std::collections::BTreeSet<_> = too_large.iter().map(|op| op.op).collect();
    let view = context.view()?;
    let names = crate::ids::DisplayIds::new(&view, &context.aliases()?);
    let mut items = std::collections::BTreeSet::new();
    for entry in context.store.outbox()? {
        if !ops.contains(&entry.op.id) {
            continue;
        }
        for entity in tracker_core::affected_entities(&entry.op) {
            items.insert(match entity {
                tracker_core::Entity::Task(task) => match view.tasks.get(&task) {
                    Some(found) => format!("{} {}", names.get(task), found.title),
                    None => format!("task {task}"),
                },
                tracker_core::Entity::Project(project) => match view.projects.get(&project) {
                    Some(found) => format!("project {}", found.name),
                    None => format!("project {project}"),
                },
            });
        }
    }
    Ok(items.into_iter().collect())
}

/// What `sync repair` did in each shared project, as text and JSON.
#[cfg(feature = "sharing")]
mod shared_repair {
    use tracker_sync::{
        AccountListOutcome, ProjectRoster, RepairReport, SharedRepair, SharedRepairOutcome,
    };

    use crate::{
        app::print_json,
        context::Context,
        error::AppError,
        output::{
            RepairAccountListJson, RepairDeviceJson, RepairDeviceListJson, RepairJson,
            RepairOpJson, RepairPersonJson, RepairWaitingJson, ResultData, SharedRepairJson,
        },
    };

    pub(super) type Repaired = (RepairReport, Vec<ProjectRoster>);

    /// Prints the repair, then fails with exit code 5 if a shared project
    /// was skipped, so that it is run again.
    pub(super) fn print(
        context: &Context,
        message: String,
        (report, rosters): Repaired,
        json: bool,
    ) -> anyhow::Result<()> {
        let skipped = report.skipped();
        let repair = repair_json(context, &report, &rosters)?;
        let labels = device_labels(context, &report)?;
        let failure = (!skipped.is_empty()).then(|| skipped_error(&repair));
        let message = if skipped.is_empty() {
            message
        } else {
            format!("{message}, except the shared projects that did not finish")
        };
        if json {
            print_json(ResultData::Message {
                message,
                repair: Some(repair),
            })?;
        } else {
            print_text(&message, &repair, &labels)?;
        }
        failure.map_or(Ok(()), |error| Err(error.into()))
    }

    /// Devices as text output names them, by their ID in the JSON: this
    /// account's as `tracker sync devices` does, with their name; another
    /// account's by the start of the ID alone, since only that account sees
    /// its names.
    type Labels = std::collections::HashMap<String, String>;

    fn device_labels(context: &Context, report: &RepairReport) -> anyhow::Result<Labels> {
        let mut labels = Labels::new();
        for device in report.projects.iter().flat_map(|project| {
            project
                .device_cut_manifests_restored
                .iter()
                .map(|cut| cut.device)
        }) {
            let simple = device.to_simple_string();
            labels.insert(device.to_string(), simple[..8].to_owned());
        }
        if let Some(enrollment) = context.store.enrollment()? {
            for row in super::stored_rows(&context.store, &enrollment)? {
                labels.insert(row.id.to_string(), row.label());
            }
        }
        Ok(labels)
    }

    fn label_of(labels: &Labels, device: &str) -> String {
        labels
            .get(device)
            .cloned()
            .unwrap_or_else(|| device.to_owned())
    }

    fn print_text(message: &str, repair: &RepairJson, labels: &Labels) -> anyhow::Result<()> {
        outln!("{message}")?;
        let own = &repair.device_list;
        if !own.entries_restored.is_empty() {
            outln!(
                "restored {} of your account's device list",
                count(own.entries_restored.len(), "entry", "entries")
            )?;
        }
        for device in &own.manifests_restored {
            outln!(
                "restored the list of changes that count from your removed device {}",
                label_of(labels, device)
            )?;
        }
        for list in &repair.account_lists {
            if let Some(line) = account_list_line(list) {
                outln!("{line}")?;
            }
        }
        if repair.key_bundle_published {
            outln!("published this account's key bundle again")?;
        }
        for project in &repair.shared_projects {
            let label = label(project);
            match project.outcome.as_str() {
                "waits_for_owner" => {
                    outln!("{label} waits for its owner's repair")?;
                    continue;
                }
                "removed" => {
                    outln!("{label}: you were removed from it; nothing to restore")?;
                    continue;
                }
                "stopped" => {
                    let error = project.error.as_deref().unwrap_or("a relay fault");
                    outln!("{label} stopped: {error}")?;
                    continue;
                }
                _ => {}
            }
            let lines = lines(project, labels);
            if lines.is_empty() {
                outln!("{label}: nothing to restore")?;
            } else {
                outln!("{label}:")?;
                for line in lines {
                    outln!("  {line}")?;
                }
            }
        }
        Ok(())
    }

    /// What repair returned of another person's device list, or `None` if
    /// the relay held all of it already.
    fn account_list_line(list: &RepairAccountListJson) -> Option<String> {
        let whose = possessive(&list.person);
        let restored = (!list.entries_restored.is_empty()).then(|| {
            format!(
                "restored {} of {whose} device list",
                count(list.entries_restored.len(), "entry", "entries")
            )
        });
        let rest = match list.outcome.as_str() {
            "waits_for_account" => {
                format!("the rest of {whose} device list waits for their own repair")
            }
            "refused" => format!(
                "the relay refuses entry {} of {whose} device list; it waits for their repair or the project owner's",
                list.index.unwrap_or_default()
            ),
            "stopped" => format!(
                "{whose} device list stopped: {}; the relay may be at fault, so tell whoever runs it",
                list.error.as_deref().unwrap_or("a relay fault")
            ),
            _ => return restored,
        };
        Some(match restored {
            Some(restored) => format!("{restored}; {rest}"),
            None => rest,
        })
    }

    /// One line for each thing done or left in a repaired project.
    fn lines(project: &SharedRepairJson, labels: &Labels) -> Vec<String> {
        let mut lines = Vec::new();
        for (n, one, many, done) in [
            (
                project.roster_entries_restored.len(),
                "roster entry",
                "roster entries",
                "restored {}",
            ),
            (
                project.devices_registered,
                "device",
                "devices",
                "registered {} again",
            ),
            (
                project.envelopes_uploaded,
                "change",
                "changes",
                "uploaded {} unchanged",
            ),
            (project.ops_sealed, "change", "changes", "sealed {} anew"),
        ] {
            if n > 0 {
                lines.push(done.replace("{}", &count(n, one, many)));
            }
        }
        if !project.manifests_restored.is_empty() {
            let epochs: Vec<String> = project
                .manifests_restored
                .iter()
                .map(u32::to_string)
                .collect();
            lines.push(format!(
                "restored the cut manifest of key {} {}",
                if epochs.len() == 1 { "epoch" } else { "epochs" },
                epochs.join(", ")
            ));
        }
        for cut in &project.device_cut_manifests_restored {
            lines.push(format!(
                "restored the list of changes that count from {} removed device {}",
                possessive(&cut.person),
                label_of(labels, &cut.device)
            ));
        }
        if project.removal_continued {
            lines.push("finished the removal that was in progress".to_owned());
        }
        if !project.invitations_reposted.is_empty() {
            let people: Vec<String> = project.invitations_reposted.iter().map(who).collect();
            lines.push(format!(
                "posted {} again, to {}",
                count(people.len(), "invitation", "invitations"),
                people.join(", ")
            ));
        }
        if !project.key_updates_reposted.is_empty() {
            let people: Vec<String> = project.key_updates_reposted.iter().map(who).collect();
            lines.push(format!(
                "posted {} again, to {}",
                count(people.len(), "key update", "key updates"),
                people.join(", ")
            ));
        }
        for displaced in &project.displaced {
            lines.push(format!(
                "held change {} displaced by {} envelope; the relay keeps that one",
                short_id(&displaced.op),
                displaced
                    .person
                    .as_ref()
                    .map_or_else(|| "another account's".to_owned(), possessive)
            ));
        }
        for lost in &project.unrecoverable {
            lines.push(match &lost.person {
                Some(signer) => format!(
                    "change {} cannot be restored from this device: signed by {}",
                    short_id(&lost.op),
                    who(signer)
                ),
                None => format!(
                    "change {} cannot be restored from this device",
                    short_id(&lost.op)
                ),
            });
        }
        for waiting in &project.waiting {
            let mut what = Vec::new();
            if waiting.envelopes > 0 {
                what.push(count(waiting.envelopes, "change", "changes"));
            }
            if waiting.invitations > 0 {
                what.push(count(waiting.invitations, "invitation", "invitations"));
            }
            if waiting.key_updates > 0 {
                what.push(count(waiting.key_updates, "key update", "key updates"));
            }
            lines.push(format!(
                "waits for {} repair: {}",
                possessive(&waiting.person),
                what.join(", ")
            ));
        }
        lines
    }

    /// Exit code 5, naming the projects to repair again.
    fn skipped_error(repair: &RepairJson) -> AppError {
        let (waiting, stopped): (Vec<_>, Vec<_>) = repair
            .shared_projects
            .iter()
            .filter(|project| !matches!(project.outcome.as_str(), "repaired" | "removed"))
            .partition(|project| project.outcome == "waits_for_owner");
        let names = |projects: &[&SharedRepairJson]| {
            projects
                .iter()
                .map(|project| label(project))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut reasons = Vec::new();
        if !waiting.is_empty() {
            reasons.push(format!(
                "{} {} for the owner's repair; run tracker sync repair again once the owner has run it",
                names(&waiting),
                if waiting.len() == 1 { "waits" } else { "wait" }
            ));
        }
        if !stopped.is_empty() {
            reasons.push(format!(
                "the relay is at fault with {}; tell whoever runs the relay, then run tracker sync repair again",
                names(&stopped)
            ));
        }
        AppError::Sync(format!(
            "repair did not finish: {}; it is safe to run again",
            reasons.join("; ")
        ))
    }

    fn repair_json(
        context: &Context,
        report: &RepairReport,
        rosters: &[ProjectRoster],
    ) -> anyhow::Result<RepairJson> {
        let view = context.view()?;
        let aliases = context.aliases()?;
        let me = context.identity()?;
        let shared_projects = report
            .projects
            .iter()
            .map(|repair| {
                let found = view.projects.get(&repair.project);
                let roster = rosters
                    .iter()
                    .find(|roster| roster.project == repair.project);
                let people = People { roster, me: &me };
                project_json(repair, found, &aliases, &people)
            })
            .collect();
        // Another account's list is of a person on one of the rosters.
        let anyone = |account| {
            let roster = rosters
                .iter()
                .find(|roster| roster.people.iter().any(|person| person.account == account));
            let mut person = People { roster, me: &me }.get(account);
            person
                .share_code
                .get_or_insert_with(|| tracker_sync::share_code(account).to_string());
            person
        };
        let account_lists = report
            .account_lists
            .iter()
            .map(|list| {
                let (outcome, index, error) = match &list.outcome {
                    AccountListOutcome::Complete => ("complete", None, None),
                    AccountListOutcome::WaitsForAccount { index } => {
                        ("waits_for_account", Some(*index), None)
                    }
                    AccountListOutcome::Refused { index } => ("refused", Some(*index), None),
                    AccountListOutcome::Stopped(error) => {
                        ("stopped", None, Some(error.to_string()))
                    }
                };
                RepairAccountListJson {
                    person: anyone(list.account),
                    entries_restored: list.entries_restored.clone(),
                    outcome: outcome.to_owned(),
                    index,
                    error,
                }
            })
            .collect();
        Ok(RepairJson {
            key_bundle_published: report.bundle_published,
            device_list: RepairDeviceListJson {
                entries_restored: report.device_list.entries_restored.clone(),
                manifests_restored: report
                    .device_list
                    .manifests_restored
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            },
            account_lists,
            shared_projects,
        })
    }

    fn project_json(
        repair: &SharedRepair,
        found: Option<&tracker_core::Project>,
        aliases: &tracker_app::ids::Aliases,
        people: &People<'_>,
    ) -> SharedRepairJson {
        let (outcome, error) = match &repair.outcome {
            SharedRepairOutcome::Repaired => ("repaired", None),
            SharedRepairOutcome::WaitsForOwner => ("waits_for_owner", None),
            SharedRepairOutcome::Removed => ("removed", None),
            SharedRepairOutcome::Stopped(error) => ("stopped", Some(error.to_string())),
        };
        SharedRepairJson {
            project: repair.project.to_string(),
            project_name: found.map(|project| project.name.clone()),
            key: found
                .and_then(|project| tracker_app::ids::shown_key(project, aliases))
                .map(str::to_owned),
            owner: repair.is_owner,
            outcome: outcome.to_owned(),
            error,
            roster_entries_restored: repair.roster_entries_restored.clone(),
            manifests_restored: repair.manifests_restored.clone(),
            device_cut_manifests_restored: repair
                .device_cut_manifests_restored
                .iter()
                .map(|cut| RepairDeviceJson {
                    person: people.get(cut.account),
                    device: cut.device.to_string(),
                })
                .collect(),
            removal_continued: repair.removal_continued,
            devices_registered: repair.devices_registered.len(),
            envelopes_uploaded: repair.envelopes_uploaded.len(),
            ops_sealed: repair.ops_sealed.len(),
            invitations_reposted: repair
                .invitations_reposted
                .iter()
                .map(|account| people.get(*account))
                .collect(),
            key_updates_reposted: repair
                .key_updates_reposted
                .iter()
                .map(|account| people.get(*account))
                .collect(),
            displaced: repair
                .displaced
                .iter()
                .map(|displaced| RepairOpJson {
                    op: displaced.op.to_string(),
                    person: displaced.by.map(|account| people.get(account)),
                })
                .collect(),
            unrecoverable: repair
                .unrecoverable
                .iter()
                .map(|lost| RepairOpJson {
                    op: lost.op.to_string(),
                    person: lost.signer.map(|account| people.get(account)),
                })
                .collect(),
            waiting: repair
                .waiting
                .iter()
                .map(|waiting| RepairWaitingJson {
                    person: people.get(waiting.account),
                    envelopes: waiting.envelopes,
                    invitations: waiting.invitations,
                    key_updates: waiting.key_updates,
                })
                .collect(),
        }
    }

    /// Names accounts by the project's roster, with the names said in it.
    struct People<'a> {
        roster: Option<&'a ProjectRoster>,
        me: &'a tracker_app::people::Me,
    }

    impl People<'_> {
        fn get(&self, account: tracker_core::SyncAccountId) -> RepairPersonJson {
            let listed = self.roster.and_then(|roster| {
                roster
                    .people
                    .iter()
                    .find(|person| person.account == account)
            });
            RepairPersonJson {
                account: account
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
                share_code: listed.map(|person| person.share_code.to_string()),
                person: listed.map(|person| person.person.to_string()),
                name: listed.and_then(|person| {
                    if self.me.is_me(person.person) {
                        Some("me".to_owned())
                    } else {
                        person.name.clone()
                    }
                }),
            }
        }
    }

    fn label(project: &SharedRepairJson) -> String {
        let name = project.project_name.as_deref().unwrap_or(&project.project);
        match &project.key {
            Some(key) => format!("{name} ({key})"),
            None => name.to_owned(),
        }
    }

    /// A person as text output names them: their name, else the start of
    /// their share code, else of their account ID.
    fn who(person: &RepairPersonJson) -> String {
        if let Some(name) = person.name.as_deref().filter(|name| !name.is_empty()) {
            return name.to_owned();
        }
        match &person.share_code {
            // `tracker-share-1-abcde-fghij…`, as `share members` shows codes.
            Some(code) => format!("{}…", code.get(..27).unwrap_or(code)),
            None => format!("account {}", short_id(&person.account)),
        }
    }

    fn possessive(person: &RepairPersonJson) -> String {
        if person.name.as_deref() == Some("me") {
            "your own".to_owned()
        } else {
            format!("{}'s", who(person))
        }
    }

    fn short_id(op: &str) -> &str {
        op.get(..8).unwrap_or(op)
    }

    fn count(n: usize, one: &str, many: &str) -> String {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{RepairAccountListJson, RepairPersonJson, account_list_line};

        fn dana(entries: Vec<u64>, outcome: &str, index: Option<u64>) -> RepairAccountListJson {
            RepairAccountListJson {
                person: RepairPersonJson {
                    account: "ab".repeat(32),
                    share_code: None,
                    person: None,
                    name: Some("Dana".to_owned()),
                },
                entries_restored: entries,
                outcome: outcome.to_owned(),
                index,
                error: (outcome == "stopped").then(|| "a fault".to_owned()),
            }
        }

        #[test]
        fn another_person_s_device_list_says_what_went_back_and_what_waits() {
            assert_eq!(account_list_line(&dana(vec![], "complete", None)), None);
            assert_eq!(
                account_list_line(&dana(vec![1, 2], "complete", None)).as_deref(),
                Some("restored 2 entries of Dana's device list")
            );
            assert_eq!(
                account_list_line(&dana(vec![1, 2], "waits_for_account", Some(3))).as_deref(),
                Some(
                    "restored 2 entries of Dana's device list; the rest of Dana's device list waits for their own repair"
                )
            );
            assert_eq!(
                account_list_line(&dana(vec![], "refused", Some(1))).as_deref(),
                Some(
                    "the relay refuses entry 1 of Dana's device list; it waits for their repair or the project owner's"
                )
            );
            assert_eq!(
                account_list_line(&dana(vec![1], "stopped", None)).as_deref(),
                Some(
                    "restored 1 entry of Dana's device list; Dana's device list stopped: a fault; the relay may be at fault, so tell whoever runs it"
                )
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use tracker_sync::DeviceListRepairStop as Stop;

    use super::device_list_stop_message;

    #[test]
    fn a_repair_that_stops_at_the_device_list_says_why_in_plain_words() {
        let laptop = tracker_core::DeviceId::from_bytes([0xc4; 16]);
        let name = |_| "laptop (c4c4c4c4)".to_owned();
        let refused = device_list_stop_message(
            Stop::RemovalRefused {
                index: 3,
                device: laptop,
            },
            name,
        );
        assert_eq!(
            refused,
            "repair stopped at your account's device list: the relay will not take back the removal of device laptop (c4c4c4c4): it holds changes that the device sent after the relay was restored. Your other devices keep refusing what it signs; tell whoever runs the relay"
        );
        for stop in [
            Stop::Conflict { index: 2 },
            Stop::NoManifest {
                index: 3,
                device: laptop,
            },
            Stop::NotListed {
                index: 3,
                device: laptop,
            },
            Stop::RemovalRefused {
                index: 3,
                device: laptop,
            },
            Stop::Refused { index: 2 },
        ] {
            let message = device_list_stop_message(stop, name);
            assert!(!message.contains("manifest"), "plain words: {message}");
            assert!(!message.contains("safe to run again"), "{message}");
        }
    }
}
