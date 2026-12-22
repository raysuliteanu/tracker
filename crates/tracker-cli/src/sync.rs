//! `tracker sync`: enrolling this store with a relay.

use std::io::{BufRead as _, IsTerminal as _};

use anyhow::Context as _;
use tracker_store::{EnrollmentState, StorePaths};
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
    output::{DeviceJson, ResultData},
};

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
        SyncCommand::Devices => devices(json),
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
    match context
        .store
        .enrollment()?
        .map(|enrollment| enrollment.state)
    {
        Some(EnrollmentState::Disabled) => return re_enable(&paths, context, &origin, &args, json),
        Some(EnrollmentState::Enrolled) => {
            return Err(AppError::conflict("this store is already enrolled in sync").into());
        }
        // Another new account would conflict with the unfinished one.
        Some(EnrollmentState::Registering) if !args.join && !args.resume => {
            return Err(AppError::conflict(format!(
                "an earlier tracker sync enable did not finish; run tracker sync enable --relay {} --resume and enter the recovery phrase it showed",
                origin.as_str()
            ))
            .into());
        }
        _ => {}
    }
    let secrets = secret_store(&paths, backend);
    let transport = transport(&origin)?;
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
    let outcome = sync_once(store, &transport, secrets.as_ref(), &mut random, now_ms()?)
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
    if new_account {
        outln!("created a sync account at {}", origin.as_str())?;
    } else if args.join {
        outln!("joined the sync account at {}", origin.as_str())?;
    } else {
        outln!("finished enrolling with {}", origin.as_str())?;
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
        });
    }
    outln!("{message}")?;
    Ok(())
}

pub fn devices(json: bool) -> anyhow::Result<()> {
    let paths = StorePaths::discover().context("discover Tracker paths")?;
    let mut context = Context::open()?;
    let enrollment = enrolled(&context)?;
    let (origin, secrets) = recorded(&paths, &enrollment)?;
    let transport = transport(&origin)?;
    let engine = SyncEngine::open(&mut context.store, &transport, secrets.as_ref())
        .map_err(|error| AppError::Sync(format!("cannot list devices: {error}")))?;
    let current = engine.device_id();
    let devices: Vec<DeviceJson> = engine
        .devices()
        .map_err(|error| AppError::Sync(format!("cannot list devices: {error}")))?
        .into_iter()
        .map(|device| DeviceJson {
            id: device.device_id.to_string(),
            current: device.device_id == current,
        })
        .collect();
    if json {
        return print_json(ResultData::Devices { devices });
    }
    for device in devices {
        if device.current {
            outln!("{}  (this device)", device.id)?;
        } else {
            outln!("{}", device.id)?;
        }
    }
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
    let relay = enrollment.map(|enrollment| enrollment.relay);
    if json {
        return print_json(ResultData::SyncStatus {
            state: state.to_owned(),
            relay,
            last_success,
            last_error: recorded.last_error,
            pending,
            quarantined,
            rejected,
        });
    }
    outln!("sync: {}", state.replace('_', " "))?;
    if let Some(relay) = relay {
        outln!("relay: {relay}")?;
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
    if let Some(error) = recorded.last_error {
        outln!("last error: {error}")?;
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
        return print_json(ResultData::Message { message });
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
    let enrolled = store.enrollment().ok()??.state == EnrollmentState::Enrolled;
    if !enrolled {
        return None;
    }
    let status = store.sync_status().ok()?;
    if let Some(error) = status.last_error {
        return Some(format!(
            "warning: sync is failing: {error}; run tracker sync status"
        ));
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

/// An invitation that waits for an answer, or a project shared with me that
/// does not show my name yet. Roster faults and keyring records kept for a
/// newer version are recorded as the sync's error, so the line above names
/// them.
fn sharing_warning(store: &tracker_store::Store) -> Option<String> {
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

/// The enrollment, if sync is enabled.
pub(crate) fn enrolled(context: &Context) -> anyhow::Result<tracker_store::Enrollment> {
    Ok(context
        .store
        .enrollment()?
        .filter(|enrollment| enrollment.state == EnrollmentState::Enrolled)
        .ok_or_else(|| AppError::usage("sync is not enabled; run tracker sync enable"))?)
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
    // The daemon may be syncing; wait for it rather than fail.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let result = sync_once(
            &mut context.store,
            &transport,
            secrets.as_ref(),
            &mut OsRandom,
            now_ms()?,
        );
        match result {
            Err(SyncError::Busy) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            result => {
                let outcome =
                    result.map_err(|error| AppError::Sync(format!("sync failed: {error}")))?;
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
    loop {
        let result = SyncEngine::open_at(
            &mut context.store,
            &transport,
            secrets.as_ref(),
            origin.clone(),
        )
        .and_then(|mut engine| engine.repair(invite, &mut OsRandom, now_ms().unwrap_or(0)));
        match result {
            Err(SyncError::Busy) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            result => {
                result.map_err(|error| {
                    AppError::Sync(format!("repair failed: {error}; it is safe to run again"))
                })?;
                break;
            }
        }
    }
    if moving {
        // A running daemon still talks to the old relay.
        crate::daemon::restart_if_running(&paths)?;
    }
    let message = if moving {
        format!("moved sync to {}", origin.as_str())
    } else {
        format!("repaired sync with {}", origin.as_str())
    };
    if json {
        return print_json(ResultData::Message { message });
    }
    outln!("{message}")?;
    Ok(())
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
    #[cfg(feature = "sharing")]
    say_unsaid_name(&paths, &mut context, &outcome)?;
    if let Some((stream, error)) = outcome.pull.faults.first() {
        return Err(AppError::Sync(format!("sync failed for stream {stream}: {error}")).into());
    }
    let (pushed, pulled) = (
        outcome.push.pushed,
        outcome.pull.applied + outcome.pull.released,
    );
    let (quarantined, rejected) = (outcome.pull.quarantined, outcome.pull.rejected);
    if json {
        return print_json(ResultData::Synced {
            pushed,
            pulled,
            quarantined,
            rejected,
            too_large: outcome.push.too_large.len(),
        });
    }
    outln!("synced: pushed {pushed}, pulled {pulled}")?;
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

/// Says my name in joined projects that do not show it yet, as after an
/// acceptance interrupted before it; the next sync sends it.
#[cfg(feature = "sharing")]
fn say_unsaid_name(
    paths: &StorePaths,
    context: &mut Context,
    outcome: &tracker_sync::SyncOutcome,
) -> anyhow::Result<()> {
    if outcome.sharing.names_unsaid.is_empty() {
        return Ok(());
    }
    if let Some(name) = crate::config::Config::load(paths)?.name {
        crate::people::say_name(context, &name, true)?;
    }
    Ok(())
}

/// The phrase from one line of standard input, or a hidden prompt.
fn read_phrase(from_stdin: bool) -> anyhow::Result<RecoveryPhrase> {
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
