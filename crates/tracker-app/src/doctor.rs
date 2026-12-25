//! The checks of `tracker doctor` that read only local files: configuration,
//! the project file, the store, and the sync and sharing state the store
//! records. Each returns results instead of printing, so `tracker doctor` and
//! a later interactive setup share them. None of them writes anything: paths
//! are found without moving an old config, and the store is opened read-only
//! and never migrated.

use std::path::Path;

use tracker_store::{
    Enrollment, EnrollmentState, IncomingState, InvitationStep, SharedRole, Store, StorePaths,
};

use crate::{
    config::{Config, PROJECT_FILE, ProjectFile},
    devices::OwnState,
};

/// How a check came out. Only `Fail` makes `tracker doctor` fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Ok,
    /// Not run, because it does not apply or an earlier check failed.
    Skip,
    Warn,
    Fail,
}

impl Status {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Skip => "skip",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

/// One line of `tracker doctor`: the area checked, what was found, and what
/// to do about it, as a command where there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub area: &'static str,
    pub status: Status,
    pub message: String,
    pub fix: Option<String>,
}

impl Check {
    pub fn ok(area: &'static str, message: impl Into<String>) -> Self {
        Self::new(area, Status::Ok, message)
    }

    pub fn skip(area: &'static str, message: impl Into<String>) -> Self {
        Self::new(area, Status::Skip, message)
    }

    pub fn warn(area: &'static str, message: impl Into<String>) -> Self {
        Self::new(area, Status::Warn, message)
    }

    pub fn fail(area: &'static str, message: impl Into<String>) -> Self {
        Self::new(area, Status::Fail, message)
    }

    fn new(area: &'static str, status: Status, message: impl Into<String>) -> Self {
        Self {
            area,
            status,
            message: message.into(),
            fix: None,
        }
    }

    #[must_use]
    pub fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }
}

/// What the local checks found, for the checks that need it.
pub struct Local {
    pub paths: Option<StorePaths>,
    /// The configuration, if it loaded.
    pub config: Option<Config>,
    /// The store, opened read-only, if it exists with this version's schema.
    pub store: Option<Store>,
    /// The sync enrollment the store records.
    pub enrollment: Option<Enrollment>,
}

/// Checks the configuration, the store and the project file, in that order.
/// Each degrades on its own: a config that does not load still lets the
/// store be checked, and a store that does not open still lets the project
/// file be read.
pub fn local(checks: &mut Vec<Check>) -> Local {
    let (paths, config) = configuration(checks);
    let store = match &paths {
        Some(paths) => store(paths, checks),
        None => {
            checks.push(Check::skip(
                "store",
                "not checked: where the data is depends on the configuration",
            ));
            None
        }
    };
    project_file(store.as_ref(), checks);
    let enrollment = store
        .as_ref()
        .and_then(|store| store.enrollment().ok().flatten());
    Local {
        paths,
        config,
        store,
        enrollment,
    }
}

fn configuration(checks: &mut Vec<Check>) -> (Option<StorePaths>, Option<Config>) {
    const AREA: &str = "configuration";
    let paths = match StorePaths::discover_read_only() {
        Ok(paths) => paths,
        Err(error) => {
            checks.push(
                Check::fail(AREA, error.to_string())
                    .fix("correct the file named, or move it away to use the defaults"),
            );
            return (None, None);
        }
    };
    let path = paths.config();
    match Config::load(&paths) {
        Ok(config) => {
            let message = if path.exists() {
                display_path(&path)
            } else {
                format!("{} does not exist; the defaults apply", display_path(&path))
            };
            checks.push(Check::ok(AREA, message));
            (Some(paths), Some(config))
        }
        Err(error) => {
            checks.push(
                Check::fail(
                    AREA,
                    one_line(&format!("{}: {error:#}", display_path(&path))),
                )
                .fix(format!("correct {} in an editor", display_path(&path))),
            );
            (Some(paths), None)
        }
    }
}

/// Opens the store read-only if its schema is this version's.
fn store(paths: &StorePaths, checks: &mut Vec<Check>) -> Option<Store> {
    const AREA: &str = "store";
    let home = paths.home();
    let database = paths.database();
    if let Some(problem) = not_writable(home, &database) {
        checks.push(
            Check::fail(AREA, problem)
                .fix("make it owned and writable by this user, or set TRACKER_HOME"),
        );
        // Reading may still work; the lines below say whether it does.
    }
    let expected = Store::SCHEMA_VERSION;
    let found = match Store::schema_version_at(&database) {
        Ok(found) => found,
        Err(error) => {
            checks.push(
                Check::fail(
                    AREA,
                    format!("cannot open {}: {error}", display_path(&database)),
                )
                .fix("check the file's owner and mode; restore it from a backup if it is damaged"),
            );
            return None;
        }
    };
    let store = match found {
        None => {
            checks.push(Check::ok(
                AREA,
                format!(
                    "{}: no store yet; the first command creates it",
                    display_path(home)
                ),
            ));
            return None;
        }
        Some(version) if version > expected => {
            checks.push(
                Check::fail(
                    AREA,
                    format!(
                        "{}: schema {version} is newer than this tracker's ({expected})",
                        display_path(home)
                    ),
                )
                .fix("upgrade tracker to the version that last opened the store"),
            );
            return None;
        }
        Some(version) if version < expected => {
            checks.push(
                Check::warn(
                    AREA,
                    format!(
                        "{}: schema {version}; the next command upgrades it to {expected}, after which older versions cannot open it",
                        display_path(home)
                    ),
                )
                .fix("upgrade tracker on every device that uses this store first"),
            );
            return None;
        }
        Some(_) => match Store::peek(&database) {
            Ok(Some(store)) => store,
            Ok(None) => {
                checks.push(Check::fail(
                    AREA,
                    format!("{} changed while it was checked", display_path(&database)),
                ));
                return None;
            }
            Err(error) => {
                checks.push(Check::fail(
                    AREA,
                    format!("cannot open {}: {error}", display_path(&database)),
                ));
                return None;
            }
        },
    };
    if !checks
        .iter()
        .any(|check| check.area == AREA && check.status == Status::Fail)
    {
        checks.push(Check::ok(
            AREA,
            format!("{}, schema {expected}", display_path(home)),
        ));
    }
    Some(store)
}

/// Why the data directory or the database cannot be written, if they
/// cannot. Asks the system, without writing.
fn not_writable(home: &Path, database: &Path) -> Option<String> {
    use rustix::fs::{Access, access};

    // A directory that does not exist yet is made by the first command,
    // inside the nearest one that does.
    let directory = home.ancestors().find(|dir| dir.exists())?;
    if access(directory, Access::WRITE_OK | Access::EXEC_OK).is_err() {
        return Some(format!(
            "{} is not writable by this user",
            display_path(directory)
        ));
    }
    if database.exists() && access(database, Access::READ_OK | Access::WRITE_OK).is_err() {
        return Some(format!(
            "{} is not readable and writable by this user",
            display_path(database)
        ));
    }
    None
}

fn project_file(store: Option<&Store>, checks: &mut Vec<Check>) {
    const AREA: &str = "project file";
    if std::env::var_os("TRACKER_NO_PROJECT_FILE").is_some_and(|value| !value.is_empty()) {
        checks.push(Check::ok(
            AREA,
            "not looked for: TRACKER_NO_PROJECT_FILE is set",
        ));
        return;
    }
    let file = match ProjectFile::find() {
        Ok(Some(file)) => file,
        Ok(None) => {
            checks.push(Check::ok(AREA, format!("no {PROJECT_FILE} here or above")));
            return;
        }
        Err(error) => {
            let fix = if error.downcast_ref::<crate::AppError>().is_some() {
                "correct it; it holds one line, project = \"<project>\""
            } else {
                "make it readable by this user, or work outside its directory (as another user, start a login shell with su -)"
            };
            checks.push(Check::fail(AREA, one_line(&format!("{error:#}"))).fix(fix));
            return;
        }
    };
    let path = display_path(&file.path);
    let Some(store) = store else {
        checks.push(Check::warn(
            AREA,
            format!("{path}: the project it names was not looked up, since the store is not open"),
        ));
        return;
    };
    let found = store
        .load_summary()
        .map_err(anyhow::Error::from)
        .and_then(|view| {
            let aliases = store.project_aliases()?;
            crate::find_project(&view, Some(&file.project), None, &aliases)
        });
    // The project's name is not shown: it is content of the store.
    match found {
        Ok(_) => checks.push(Check::ok(AREA, format!("{path} names a project here"))),
        Err(error) if error.downcast_ref::<crate::AppError>().is_some() => checks.push(
            Check::fail(
                AREA,
                format!("{path} names a project that is not in this store, or more than one"),
            )
            .fix("run tracker project list, then change the file"),
        ),
        Err(error) => checks.push(Check::fail(
            AREA,
            format!("{path}: cannot look up its project: {error:#}"),
        )),
    }
}

/// Whether sync is enabled, and whether an enrollment stopped half way.
pub fn sync(local: &Local, checks: &mut Vec<Check>) {
    const AREA: &str = "sync";
    if local.store.is_none() {
        let no_store = local
            .paths
            .as_ref()
            .is_some_and(|paths| !paths.database().exists());
        checks.push(if no_store {
            Check::ok(AREA, "not enabled")
        } else {
            Check::skip(AREA, "not checked: the store is not open")
        });
        return;
    }
    let Some(enrollment) = &local.enrollment else {
        checks.push(Check::ok(AREA, "not enabled"));
        return;
    };
    let relay = &enrollment.relay;
    let own = match local.store.as_ref().map(crate::devices::own_state) {
        Some(Ok(own)) => own,
        Some(Err(error)) => {
            checks.push(Check::fail(
                AREA,
                format!("cannot read this device's state on the device list: {error:#}"),
            ));
            return;
        }
        None => None,
    };
    checks.push(match (enrollment.state, own) {
        (_, Some(own @ (OwnState::Removed { .. } | OwnState::Retired { .. }))) => {
            Check::warn(AREA, own.message()).fix(own.fix(relay))
        }
        (EnrollmentState::Enrolled, Some(own @ OwnState::NotListed)) => Check::fail(
            AREA,
            format!(
                "enabled with {relay}, but this device is not on the account's device list, so it does not sync"
            ),
        )
        .fix(own.fix(relay)),
        (EnrollmentState::Enrolled, _) => Check::ok(AREA, format!("enabled with {relay}")),
        (EnrollmentState::Registering, _) => Check::fail(
            AREA,
            format!("an earlier tracker sync enable with {relay} did not finish"),
        )
        .fix(format!(
            "tracker sync enable --relay {relay} --resume, with the recovery phrase it showed"
        )),
        (EnrollmentState::Disabled, _) => Check::warn(
            AREA,
            format!("disabled; changes are kept here, not sent to {relay}"),
        )
        .fix(format!("tracker sync enable --relay {relay}")),
    });
    device_removals(local, enrollment, checks);
}

/// The removals of other devices that this device began and has not
/// finished, as the store last synced them.
fn device_removals(local: &Local, enrollment: &Enrollment, checks: &mut Vec<Check>) {
    const AREA: &str = "devices";
    let Some(store) = &local.store else {
        return;
    };
    let read = || -> anyhow::Result<_> {
        let Some((_, me)) = store.local_identity()? else {
            return Ok(Vec::new());
        };
        let account = tracker_core::SyncAccountId::from_bytes(enrollment.account_id);
        Ok(crate::devices::rows(store, account, me, None)?.1)
    };
    match read() {
        Ok(rows) => {
            for row in rows.iter().filter(|row| row.removal_waiting) {
                checks.push(
                    Check::warn(
                        AREA,
                        format!("removing {} is not finished on this device", row.label()),
                    )
                    .fix(format!(
                        "tracker sync now; if it still waits, tracker sync devices remove {} with the recovery phrase",
                        row.short_id
                    )),
                );
            }
        }
        Err(error) => checks.push(Check::fail(
            AREA,
            format!("cannot read the account's devices: {error:#}"),
        )),
    }
}

/// How long sync may go without a success, with changes pending, before it
/// is a warning, as for the warning that commands print.
const OFFLINE_LIMIT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// The last sync, the outbox, held and rejected records, and changes from a
/// newer version. Only while sync is enabled.
pub fn sync_health(local: &Local, now: u64, checks: &mut Vec<Check>) {
    let (Some(store), Some(enrollment)) = (&local.store, &local.enrollment) else {
        return;
    };
    if enrollment.state != EnrollmentState::Enrolled {
        return;
    }
    let counts = store.sync_status().and_then(|status| {
        let (pending, quarantined, rejected) = store.sync_counts()?;
        Ok((status, pending, quarantined, rejected))
    });
    let (status, pending, quarantined, rejected) = match counts {
        Ok(counts) => counts,
        Err(error) => {
            checks.push(Check::fail(
                "last sync",
                format!("cannot read the sync state: {error}"),
            ));
            return;
        }
    };
    let waiting = match pending {
        0 => "nothing waiting to be sent".to_owned(),
        1 => "1 change waiting to be sent".to_owned(),
        n => format!("{n} changes waiting to be sent"),
    };
    checks.push(match (status.last_error, status.last_success) {
        (Some(error), _) => Check::fail("last sync", format!("failing: {error}"))
            .fix("tracker sync status, then tracker sync now"),
        (None, None) => {
            Check::warn("last sync", format!("never succeeded; {waiting}")).fix("tracker sync now")
        }
        (None, Some(success)) => {
            let since = now.saturating_sub(success);
            let message = format!("{}; {waiting}", ago(since));
            if let Some(wait) = status.waiting {
                Check::warn("last sync", format!("{message}; {wait}"))
            } else if pending > 0 && since > OFFLINE_LIMIT_MS {
                Check::warn("last sync", message)
                    .fix("check the network, then run tracker sync now")
            } else {
                Check::ok("last sync", message)
            }
        }
    });
    if quarantined > 0 {
        checks.push(
            Check::warn(
                "held changes",
                format!(
                    "{quarantined} from a device whose clock is more than a day ahead; they apply when that time comes"
                ),
            )
            .fix("correct that device's clock; tracker sync accept applies them here now"),
        );
    }
    if rejected > 0 {
        checks.push(
            Check::warn(
                "rejected",
                format!("{rejected} records are kept but cannot be applied"),
            )
            .fix("tracker sync status; upgrade tracker if a newer version wrote them"),
        );
    }
    match store.unsupported_op_count() {
        Ok(0) => {}
        Ok(count) => checks.push(
            Check::warn(
                "newer changes",
                format!("{count} from a newer version of Tracker are kept but not applied"),
            )
            .fix("upgrade tracker"),
        ),
        Err(error) => checks.push(Check::fail(
            "newer changes",
            format!("cannot count them: {error}"),
        )),
    }
}

/// "3 minutes ago", in the largest whole unit.
fn ago(ms: u64) -> String {
    let seconds = ms / 1000;
    let (count, unit) = match seconds {
        0..60 => return "just now".to_owned(),
        60..3_600 => (seconds / 60, "minute"),
        3_600..86_400 => (seconds / 3_600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

/// Sharing as the store last synced it: the display name, shared projects
/// that need something done, as a removal that is not finished or the
/// projects in `waiting_for_keys`, which lack the new key after a removal,
/// and invitations that wait for an answer. Only the names of shared
/// projects with a problem are shown.
pub fn sharing(
    local: &Local,
    waiting_for_keys: &[tracker_core::ProjectId],
    checks: &mut Vec<Check>,
) {
    let Some(store) = &local.store else {
        return;
    };
    if local.enrollment.is_none() {
        return;
    }
    let read = || -> anyhow::Result<_> {
        let shared = store.shared_projects()?;
        let incoming = store.incoming_invitations()?;
        let outgoing = store.outgoing_invitations()?;
        let view = store.load_summary()?;
        let me = store.local_identity()?.map(|(account, _)| account);
        let removals = store.outgoing_removals()?;
        let uncut = store.removals_without_cut()?;
        let removed = store.removed_projects()?;
        let devices = crate::devices::uncut_devices(store)?;
        let people = store.shared_people()?;
        Ok((
            shared, incoming, outgoing, view, me, removals, uncut, removed, devices, people,
        ))
    };
    let (shared, incoming, outgoing, view, me, removals, uncut, removed, devices, people) =
        match read() {
            Ok(read) => read,
            Err(error) => {
                checks.push(Check::fail(
                    "sharing",
                    format!("cannot read the sharing state: {error:#}"),
                ));
                return;
            }
        };
    let name = |project: tracker_core::ProjectId| {
        view.projects
            .get(&project)
            .map_or_else(|| format!("project {project}"), |found| found.name.clone())
    };
    let me_account = local
        .enrollment
        .as_ref()
        .map(|enrollment| tracker_core::SyncAccountId::from_bytes(enrollment.account_id));

    if !shared.is_empty() {
        match &local.config {
            None => checks.push(Check::skip(
                "display name",
                "not checked: the configuration did not load",
            )),
            Some(config) if config.name.is_none() => checks.push(
                Check::warn(
                    "display name",
                    "not set; the people of your shared projects do not see your name",
                )
                .fix("tracker config set name <name>"),
            ),
            Some(_) => checks.push(Check::ok(
                "display name",
                "you have one; tracker config get name shows it",
            )),
        }
    }

    let mut attention = Vec::new();
    for project in &shared {
        match project.role {
            SharedRole::Joined { left: true } => {}
            SharedRole::Joined { left: false } if !view.projects.contains_key(&project.project) => {
                attention.push(
                    Check::warn(
                        "shared project",
                        format!(
                            "{}: joined, but its tasks have not arrived",
                            name(project.project)
                        ),
                    )
                    .fix("tracker sync now"),
                );
            }
            SharedRole::Joined { left: false } => {
                let said = me.is_some_and(|me| {
                    view.people
                        .get(&(project.project, me))
                        .is_some_and(|person| person.accepted.is_some())
                });
                if !said {
                    attention.push(
                        Check::warn(
                            "shared project",
                            format!("{} does not show your name yet", name(project.project)),
                        )
                        .fix("set it with tracker config set name <name> if it is not set, then tracker sync now"),
                    );
                }
            }
            SharedRole::Own => {}
        }
    }
    for removal in &removals {
        let person = view
            .people
            .get(&(removal.project, removal.person))
            .and_then(|person| person.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "a person".to_owned());
        attention.push(
            Check::warn(
                "shared project",
                format!(
                    "removing {person} from {} is not finished on this device",
                    name(removal.project)
                ),
            )
            .fix("tracker sync now"),
        );
    }
    for project in &uncut {
        let here = removals.iter().any(|removal| removal.project == *project);
        let me_removed = removed.iter().any(|removed| removed.project == *project);
        if here || me_removed {
            continue;
        }
        let own = shared
            .iter()
            .any(|shared| shared.project == *project && shared.role == SharedRole::Own);
        attention.push(if own {
            Check::warn(
                "shared project",
                format!(
                    "removing a person from {} is not finished",
                    name(*project)
                ),
            )
            .fix("tracker sync now")
        } else {
            Check::warn(
                "shared project",
                format!(
                    "{}: its owner's removal of a person is not finished; its changes wait until the owner's device finishes it",
                    name(*project)
                ),
            )
            .fix("ask the owner to run tracker sync now; this device catches up at its next sync")
        });
    }
    for device in &devices {
        attention.push(if device.own {
            let whose = if me_account == Some(device.account) {
                "your".to_owned()
            } else {
                format!("{}'s", person_of(&people, &view, device.project, device.account))
            };
            Check::warn(
                "shared project",
                format!(
                    "{} still accepts changes signed by {whose} removed device {}, until this device has synced",
                    name(device.project),
                    device.label
                ),
            )
            .fix("tracker sync now")
        } else {
            Check::warn(
                "shared project",
                format!(
                    "{} waits for its owner's device, after you removed {}; until the owner's device has synced, it still accepts changes signed by that device",
                    name(device.project),
                    device.label
                ),
            )
            .fix("ask the owner to run tracker sync now; this device catches up at its next sync")
        });
    }
    for project in waiting_for_keys {
        attention.push(
            Check::warn(
                "shared project",
                format!(
                    "{} waits for the new key from its owner, after a person was removed",
                    name(*project)
                ),
            )
            .fix("ask the owner to run tracker sync now, then run tracker sync now here"),
        );
    }
    for invitation in &outgoing {
        if invitation.step < InvitationStep::Posted {
            attention.push(
                Check::warn(
                    "shared project",
                    format!(
                        "{}: an invitation is not in its invitee's mailbox yet",
                        name(invitation.project)
                    ),
                )
                .fix("tracker sync now"),
            );
        }
    }
    if attention.is_empty() {
        let count = shared.len();
        checks.push(Check::ok(
            "sharing",
            match count {
                0 => "no shared projects".to_owned(),
                1 => "1 shared project; it needs nothing".to_owned(),
                n => format!("{n} shared projects; none needs anything"),
            },
        ));
    } else {
        checks.extend(attention);
    }

    let waiting = incoming
        .iter()
        .filter(|invitation| invitation.state == IncomingState::Seen)
        .count();
    if waiting > 0 {
        let message = if waiting == 1 {
            "1 waits for an answer".to_owned()
        } else {
            format!("{waiting} wait for an answer")
        };
        checks.push(Check::warn("invitations", message).fix("tracker share invites"));
    }
}

/// A person of a shared project as sharing commands name them: the name
/// they say there, else the start of their share code.
fn person_of(
    people: &[tracker_store::SharedPerson],
    view: &tracker_core::View,
    project: tracker_core::ProjectId,
    account: tracker_core::SyncAccountId,
) -> String {
    people
        .iter()
        .find(|person| person.project == project && person.account == account)
        .and_then(|person| view.people.get(&(project, person.person)))
        .and_then(|person| person.name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            let letters = account.share_code_letters();
            format!("tracker-share-1-{}-{}…", &letters[..5], &letters[5..10])
        })
}

/// A message on one line: a parser's multi-line error becomes its first
/// line, which says where, and its last, which says what.
fn one_line(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    match lines.next_back() {
        Some(last) => format!("{first}; {last}"),
        None => first.to_owned(),
    }
}

/// A path with the home directory shown as `~`.
pub fn display_path(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty())
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".to_owned()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_uses_the_largest_whole_unit() {
        assert_eq!(ago(59_999), "just now");
        assert_eq!(ago(60_000), "1 minute ago");
        assert_eq!(ago(2 * 3_600_000 + 5), "2 hours ago");
        assert_eq!(ago(3 * 86_400_000), "3 days ago");
    }

    #[test]
    fn multi_line_errors_become_one_line() {
        assert_eq!(one_line("plain"), "plain");
        assert_eq!(
            one_line("parse error at line 1\n  |\n1 | x\n  |  ^\nexpected `=`\n"),
            "parse error at line 1; expected `=`"
        );
    }

    #[test]
    fn statuses_order_by_severity() {
        assert!(Status::Fail > Status::Warn);
        assert!(Status::Warn > Status::Skip);
        assert!(Status::Skip > Status::Ok);
    }
}
