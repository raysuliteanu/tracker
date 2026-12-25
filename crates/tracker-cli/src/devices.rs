//! `tracker sync devices`: the account's devices, removing another one with
//! the recovery phrase, and retiring this one (encryption specification,
//! "Removing a device", Stage 1: no key changes).

use std::io::{BufRead as _, IsTerminal as _, Write as _};

use anyhow::Context as _;
use tracker_app::devices::{self, OwnState, Row, State};
use tracker_core::{DeviceId, SyncAccountId};
use tracker_store::{EnrollmentState, StorePaths};
use tracker_sync::{
    DeviceRemoval, HttpTransport, OsRandom, Retirement, SecretStore, SyncEngine, SyncError,
};

use crate::{
    app::print_json,
    cli::{DevicesCommand, DevicesRemoveArgs, SyncDevicesArgs},
    context::{Context, now_ms},
    error::AppError,
    output::{DeviceJson, DeviceRemovedJson, DeviceRetiredJson, ResultData},
};

/// What a removed device's holder can still read, in the user guide's
/// words, which a test holds the guide to.
macro_rules! read_later {
    () => {
        "whoever holds that device could still read changes written from now on, if they also get them from the relay or from a copy of the relay's data"
    };
}

/// Said before the phrase is read, and kept in the JSON result.
const KEEPS_KEYS: &str = concat!(
    "It keeps the tasks and keys it already has: this version of Tracker does not change your keys, so ",
    read_later!(),
    "."
);
const UNSENT_LOST: &str = "Changes it had not sent are lost.";
const UPGRADE_FIRST: &str = "Every other device of your account must run this version of Tracker or later: an older one keeps accepting changes from a removed device if a relay serves them.";

pub fn command(args: SyncDevicesArgs, json: bool) -> anyhow::Result<()> {
    match args.command {
        None => list(json),
        Some(DevicesCommand::Remove(args)) => remove(&args, json),
        Some(DevicesCommand::Retire(args)) => retire(args.yes, json),
    }
}

/// A store with its relay connection and device keys.
struct Session {
    context: Context,
    transport: HttpTransport,
    secrets: Box<dyn SecretStore>,
    relay: String,
    account: SyncAccountId,
    me: DeviceId,
}

impl Session {
    /// Fails, saying why and what to run, unless sync is enabled; with
    /// `left`, a store whose device was removed or retired opens too.
    fn open(left: bool) -> anyhow::Result<Self> {
        let paths = StorePaths::discover().context("discover Tracker paths")?;
        let context = Context::open()?;
        let enrollment = match context.store.enrollment()? {
            Some(enrollment)
                if left
                    && matches!(
                        devices::own_state(&context.store)?,
                        Some(OwnState::Removed { .. } | OwnState::Retired { .. })
                    ) =>
            {
                enrollment
            }
            _ => crate::sync::enrolled(&context)?,
        };
        let (origin, secrets) = crate::sync::recorded(&paths, &enrollment)?;
        let transport = crate::sync::transport(&origin)?;
        let (_, me) = context
            .store
            .local_identity()?
            .context("an enrolled store has a device ID")?;
        Ok(Self {
            context,
            transport,
            secrets,
            relay: enrollment.relay,
            account: SyncAccountId::from_bytes(enrollment.account_id),
            me,
        })
    }

    fn syncs(&self) -> anyhow::Result<bool> {
        Ok(self
            .context
            .store
            .enrollment()?
            .is_some_and(|enrollment| enrollment.state == EnrollmentState::Enrolled))
    }

    /// Runs `work` with the sync engine, waiting for a running sync to end.
    fn engine<R>(
        &mut self,
        work: impl FnOnce(&mut SyncEngine<'_, HttpTransport>) -> anyhow::Result<R>,
    ) -> anyhow::Result<R> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match SyncEngine::open(
                &mut self.context.store,
                &self.transport,
                self.secrets.as_ref(),
            ) {
                Err(SyncError::Busy) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Ok(mut engine) => return work(&mut engine),
                Err(error) => {
                    return Err(AppError::Sync(format!("sync failed: {error}")).into());
                }
            }
        }
    }

    /// Reads the account's device list from the relay, and the devices the
    /// relay has, then returns every device. Offline, it warns and shows
    /// what this device last verified. When the list keeps this device from
    /// syncing, it shows the list and says so.
    fn rows(&mut self, offline_ok: bool) -> anyhow::Result<(bool, Vec<Row>)> {
        let mut registered = None;
        if self.syncs()? {
            let relay = self.relay.clone();
            let found = self.engine(|engine| {
                match engine.sync_device_list() {
                    Ok(()) => {}
                    Err(
                        SyncError::DeviceRemoved { .. }
                        | SyncError::DeviceRetired { .. }
                        | SyncError::DeviceNotListed,
                    ) if offline_ok => return Ok(Ok(None)),
                    Err(SyncError::Offline(detail)) if offline_ok => return Ok(Err(detail)),
                    Err(error) => return Err(failure(error, &relay)),
                }
                let devices = engine.devices().map_err(|error| failure(error, &relay))?;
                Ok(Ok(Some(
                    devices
                        .iter()
                        .map(|device| DeviceId::from_bytes(*device.device_id.as_bytes()))
                        .collect::<Vec<_>>(),
                )))
            })?;
            match found {
                Ok(found) => registered = found,
                Err(detail) => errln!(
                    "warning: the relay cannot be reached ({detail}); showing what this device last verified"
                ),
            }
        }
        devices::rows(
            &self.context.store,
            self.account,
            self.me,
            registered.as_deref(),
        )
    }

    /// A refusal because the device list keeps this device from syncing,
    /// in the words `sync status` uses.
    fn own_state(&self) -> anyhow::Result<Option<OwnState>> {
        devices::own_state(&self.context.store)
    }
}

/// A failed sync as a message with exit code 5. When the device list keeps
/// this device from syncing, it says so and what to do, with `relay`, the
/// recorded relay.
pub(crate) fn failure(error: SyncError, relay: &str) -> anyhow::Error {
    let own = match error {
        SyncError::DeviceRemoved { time } => OwnState::Removed { time },
        SyncError::DeviceRetired { time } => OwnState::Retired { time },
        SyncError::DeviceNotListed => OwnState::NotListed,
        error => return AppError::Sync(format!("sync failed: {error}")).into(),
    };
    crate::sync::said_own_state();
    AppError::Sync(format!("{}; {}", own.message(), own.fix(relay))).into()
}

fn list(json: bool) -> anyhow::Result<()> {
    let mut session = Session::open(true)?;
    let (device_list, rows) = session.rows(true)?;
    if let Some(own) = session.own_state()? {
        crate::sync::said_own_state();
        errln!("warning: {}; {}", own.message(), own.fix(&session.relay));
    }
    if json {
        return print_json(ResultData::Devices {
            devices: rows.iter().map(device_json).collect(),
            device_list,
        });
    }
    let name = |row: &Row| row.name.clone().unwrap_or_else(|| "(no name)".to_owned());
    let width = rows
        .iter()
        .map(|row| name(row).chars().count())
        .max()
        .unwrap_or(0);
    for row in &rows {
        let mut line = format!("{}  {:width$}", row.short_id, name(row));
        if let Some(state) = describe(row) {
            line.push_str("  ");
            line.push_str(&state);
        }
        if row.current {
            line.push_str("  (this device)");
        }
        outln!("{}", line.trim_end())?;
    }
    for row in rows.iter().filter(|row| row.removal_waiting) {
        outln!("{}", waiting_line(row))?;
    }
    Ok(())
}

/// The state column of a device's line.
fn describe(row: &Row) -> Option<String> {
    let date = |time: Option<u64>| time.map(devices::date).unwrap_or_default();
    Some(match row.state? {
        State::Live => format!("live since {}", date(row.added)),
        State::Retired => format!("retired {}", date(row.since)),
        State::Removed => format!("removed {}", date(row.since)),
        State::NotListed => "not on the device list".to_owned(),
    })
}

pub(crate) fn waiting_line(row: &Row) -> String {
    format!(
        "Removing {} is not finished: run tracker sync now, and if it still waits, tracker sync devices remove {} with the recovery phrase.",
        row.label(),
        row.short_id
    )
}

fn device_json(row: &Row) -> DeviceJson {
    DeviceJson {
        id: row.id.to_string(),
        short_id: row.short_id.clone(),
        name: row.name.clone(),
        current: row.current,
        state: row.state.map(|state| state.as_str().to_owned()),
        added: row.added.and_then(devices::rfc3339),
        state_since: row.since.and_then(devices::rfc3339),
        removal_waiting: row.removal_waiting,
    }
}

fn relay_without_lists(what: &str) -> anyhow::Error {
    AppError::Sync(format!(
        "the relay does not keep device lists; whoever runs it must upgrade it before {what}"
    ))
    .into()
}

/// Refuses, before anything else, on a relay that keeps no device lists.
fn require_device_lists(session: &Session, what: &str) -> anyhow::Result<()> {
    let info = tracker_sync::relay_info(&session.transport)
        .map_err(|error| AppError::Sync(format!("{error}; nothing was changed")))?;
    if info.device_list {
        Ok(())
    } else {
        Err(relay_without_lists(what))
    }
}

fn remove(args: &DevicesRemoveArgs, json: bool) -> anyhow::Result<()> {
    let mut session = Session::open(false)?;
    require_device_lists(&session, "a device can be removed")?;
    let (_, rows) = session.rows(false)?;
    let target = devices::resolve(&rows, &args.device)?.clone();
    if target.current {
        return Err(AppError::conflict(
            "a device cannot remove itself; to take this device out of the account, run tracker sync devices retire",
        )
        .into());
    }
    if target.state == Some(State::Removed) {
        return already_removed(&target, target.since.unwrap_or_default(), json);
    }
    if !args.phrase_stdin && !std::io::stdin().is_terminal() {
        // Refused as joining refuses, before anything is said.
        crate::sync::read_phrase(false)?;
    }
    errln!("Removing {} from your account:", target.label());
    errln!("- It can no longer sync. {KEEPS_KEYS}");
    errln!("- {UNSENT_LOST}");
    errln!("- {UPGRADE_FIRST}");
    let phrase = crate::sync::read_phrase(args.phrase_stdin)?;
    let outcome = session.engine(|engine| {
        engine
            .remove_device(target.id, &phrase, &mut OsRandom, now_ms()?)
            .map_err(|error| remove_error(error, &target))
    })?;
    drop(phrase);
    let warnings = vec![
        KEEPS_KEYS.to_owned(),
        UNSENT_LOST.to_owned(),
        UPGRADE_FIRST.to_owned(),
    ];
    match outcome {
        DeviceRemoval::AlreadyRemoved { time, .. } => already_removed(&target, time, json),
        DeviceRemoval::Removed { count, .. } => {
            if json {
                return print_json(ResultData::DeviceRemoved(removed_json(
                    &target,
                    "removed",
                    Some(count),
                    None,
                    None,
                    warnings,
                )));
            }
            outln!(
                "Removed {} from your account. It can no longer sync.",
                target.label()
            )?;
            outln!("{KEEPS_KEYS}")?;
            let sent = match count {
                1 => "It sent 1 change, which your devices keep.".to_owned(),
                n => format!("It sent {n} changes, which your devices keep."),
            };
            outln!("{sent} {UNSENT_LOST}")?;
            Ok(())
        }
        DeviceRemoval::Waiting { signed, .. } => {
            let mut lines = vec![format!(
                "Removing {} is not finished: the relay could not be reached. Until it is, that device can still sync.",
                target.label()
            )];
            lines.push(if signed {
                "The next sync finishes it: run tracker sync now once the relay can be reached. If it still waits after that, run this command again with the recovery phrase.".to_owned()
            } else {
                "Run this command again with the recovery phrase once the relay can be reached."
                    .to_owned()
            });
            if json {
                let mut all = lines;
                all.extend(warnings);
                return print_json(ResultData::DeviceRemoved(removed_json(
                    &target,
                    "waiting",
                    None,
                    None,
                    Some(signed),
                    all,
                )));
            }
            for line in lines {
                outln!("{line}")?;
            }
            Ok(())
        }
    }
}

fn removed_json(
    target: &Row,
    outcome: &str,
    changes: Option<u64>,
    removed_at: Option<u64>,
    finishes_without_phrase: Option<bool>,
    warnings: Vec<String>,
) -> DeviceRemovedJson {
    DeviceRemovedJson {
        device: target.id.to_string(),
        short_id: target.short_id.clone(),
        name: target.name.clone(),
        outcome: outcome.to_owned(),
        changes,
        removed_at: removed_at.and_then(devices::rfc3339),
        finishes_without_phrase,
        warnings,
    }
}

fn already_removed(target: &Row, time: u64, json: bool) -> anyhow::Result<()> {
    if json {
        return print_json(ResultData::DeviceRemoved(removed_json(
            target,
            "already_removed",
            None,
            Some(time),
            None,
            Vec::new(),
        )));
    }
    outln!(
        "{} was already removed on {}.",
        target.label(),
        devices::date(time)
    )?;
    Ok(())
}

/// A refused removal, naming the device. Nothing was removed.
fn remove_error(error: SyncError, target: &Row) -> anyhow::Error {
    let label = target.label();
    match error {
        SyncError::IdentityMismatch => AppError::usage(
            "that recovery phrase belongs to another account; nothing was removed",
        )
        .into(),
        SyncError::RelayWithoutDeviceList => relay_without_lists("a device can be removed"),
        SyncError::RemoveSelf => AppError::conflict(
            "a device cannot remove itself; to take this device out of the account, run tracker sync devices retire",
        )
        .into(),
        SyncError::UnknownDevice { .. } => AppError::not_found(format!(
            "the relay does not list {label} among the account's devices; nothing was removed; tracker sync devices lists them"
        ))
        .into(),
        SyncError::DeviceManifestTooLarge { count, limit } => AppError::conflict(format!(
            "{label} signed {count} changes, more than the {limit} the relay accepts for a removal; nothing was removed; ask whoever runs the relay to raise TRACKER_SERVER_MAX_CUT_DIGESTS"
        ))
        .into(),
        SyncError::DeviceRemovalRaced { .. } => AppError::conflict(format!(
            "your account's changes kept arriving while the removal of {label} was prepared; nothing was removed; run the command again"
        ))
        .into(),
        SyncError::Offline(detail) | SyncError::Connection(detail) => AppError::Sync(format!(
            "the relay cannot be reached: {detail}; nothing was removed"
        ))
        .into(),
        error => AppError::Sync(format!("removing {label} failed: {error}")).into(),
    }
}

fn retire(yes: bool, json: bool) -> anyhow::Result<()> {
    let mut session = Session::open(false)?;
    require_device_lists(&session, "a device can retire")?;
    let relay = session.relay.clone();
    session.engine(|engine| {
        engine
            .sync_device_list()
            .map_err(|error| failure(error, &relay))
    })?;
    if session
        .context
        .store
        .device_list_entries(session.account)?
        .is_empty()
    {
        return Err(no_list(&session.relay));
    }
    if !yes {
        confirm_retire()?;
    }
    let outcome = session.engine(|engine| {
        engine
            .retire_device(&mut OsRandom, now_ms()?)
            .map_err(|error| match error {
                SyncError::NoDeviceList => no_list(&relay),
                SyncError::RelayWithoutDeviceList => relay_without_lists("a device can retire"),
                error => AppError::Sync(format!("retiring this device failed: {error}")).into(),
            })
    })?;
    let own = session.me.to_string();
    let again = OwnState::Retired { time: 0 }.fix(&relay);
    match outcome {
        Retirement::Retired { time, unsent } => {
            let mut lines = vec![format!(
                "This device retired from your account on {}. It no longer syncs; its tasks stay here.",
                devices::date(time)
            )];
            match unsent {
                0 => {}
                1 => lines.push(
                    "1 change that the relay would not take was not sent and stays on this device only."
                        .to_owned(),
                ),
                n => lines.push(format!(
                    "{n} changes that the relay would not take were not sent and stay on this device only."
                )),
            }
            lines.push(capitalized(&again));
            if json {
                return print_json(ResultData::DeviceRetired(DeviceRetiredJson {
                    device: own,
                    outcome: "retired".to_owned(),
                    retired_at: devices::rfc3339(time),
                    unsent,
                    warnings: lines.split_off(1),
                }));
            }
            for line in lines {
                outln!("{line}")?;
            }
            Ok(())
        }
        Retirement::Waiting => {
            let line = "Retiring this device is not finished: the relay could not be reached. The next sync sends what it has not sent and finishes it: run tracker sync now once the relay can be reached.";
            if json {
                return print_json(ResultData::DeviceRetired(DeviceRetiredJson {
                    device: own,
                    outcome: "waiting".to_owned(),
                    retired_at: None,
                    unsent: 0,
                    warnings: vec![line.to_owned()],
                }));
            }
            outln!("{line}")?;
            Ok(())
        }
    }
}

fn no_list(relay: &str) -> anyhow::Error {
    AppError::conflict(format!(
        "this account has no device list yet, so this device cannot retire; creating the list needs the recovery phrase once: run tracker sync enable --relay {relay} --join on this device and enter the phrase, then retire again"
    ))
    .into()
}

/// Asks on the terminal whether to retire. Without one, `--yes` is needed.
fn confirm_retire() -> anyhow::Result<()> {
    if !std::io::stdin().is_terminal() {
        return Err(AppError::usage(
            "no terminal to confirm retiring this device; pass --yes to retire it",
        )
        .into());
    }
    let mut stderr = std::io::stderr().lock();
    for line in [
        "Retiring this device takes it out of your account:",
        "- It sends the changes it has not sent, then stops syncing. Its tasks stay here.",
        "- To sync it again later, join the account again with the recovery phrase; it then becomes a new device.",
        "- It keeps the keys to everything synced so far. If it might not be wiped, also remove it from another device with the recovery phrase.",
    ] {
        writeln!(stderr, "{line}").context("ask to retire")?;
    }
    write!(stderr, "Retire this device? [y/N] ").context("ask to retire")?;
    stderr.flush().context("ask to retire")?;
    drop(stderr);
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .context("read the answer")?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        Err(AppError::conflict("this device was not retired").into())
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_removal_says_what_the_device_keeps_in_the_guide_s_words() {
        let guide = include_str!("../../../USER_GUIDE.md")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(guide.contains(read_later!()));
        assert!(super::KEEPS_KEYS.contains(read_later!()));
    }
}
