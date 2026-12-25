//! The account's devices as this store last verified them: their states on
//! the device list, their names from the keyring, the removals this device
//! has not finished, and this device's own state, with the words every front
//! end uses for them (encryption specification, "Removing a device").

use tracker_core::{DeviceId, SyncAccountId};
use tracker_store::{DeviceChange, DeviceListRecord, EnrollmentState, OwnDeviceState, Store};

use crate::error::AppError;

/// A device's state on the account's device list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Live,
    Retired,
    Removed,
    /// The relay lists it and the list does not hold it, as after a join
    /// that stopped before its entry.
    NotListed,
}

impl State {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Retired => "retired",
            Self::Removed => "removed",
            Self::NotListed => "not_listed",
        }
    }
}

/// One device of the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: DeviceId,
    /// The person's name for it, from the keyring. Front ends escape it.
    pub name: Option<String>,
    /// `None` when the account has no device list.
    pub state: Option<State>,
    /// When the list added it, in seconds since 1970.
    pub added: Option<u64>,
    /// When it retired or was removed, in seconds since 1970.
    pub since: Option<u64>,
    pub current: bool,
    /// This device began removing it, and the removal is not finished.
    pub removal_waiting: bool,
    /// The start of its ID that front ends show, which names it on the
    /// command line.
    pub short_id: String,
}

impl Row {
    /// How a message names it: its name with the start of its ID, or the
    /// start of its ID alone.
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} ({})", self.short_id),
            None => self.short_id.clone(),
        }
    }
}

/// The devices: those on the verified device list in the order it added
/// them, then those that `registered` (the relay's devices, when it was
/// asked) holds and the list does not, then this device if neither holds it.
/// Returns whether the account has a list.
pub fn rows(
    store: &Store,
    account: SyncAccountId,
    me: DeviceId,
    registered: Option<&[DeviceId]>,
) -> anyhow::Result<(bool, Vec<Row>)> {
    let entries = store.device_list_entries(account)?;
    let listed = !entries.is_empty();
    let mut rows: Vec<Row> = Vec::new();
    let row = |id: DeviceId, state: Option<State>| Row {
        id,
        name: None,
        state,
        added: None,
        since: None,
        current: id == me,
        removal_waiting: false,
        short_id: String::new(),
    };
    for entry in entries {
        match entry.record {
            DeviceListRecord::Add { device, time, .. } => {
                rows.push(Row {
                    added: Some(time),
                    ..row(device, Some(State::Live))
                });
            }
            DeviceListRecord::Remove { device, time, .. } => {
                if let Some(found) = rows.iter_mut().find(|row| row.id == device) {
                    found.state = Some(State::Removed);
                    found.since = Some(time);
                }
            }
            DeviceListRecord::Retire { device, time } => {
                if let Some(found) = rows
                    .iter_mut()
                    .find(|row| row.id == device && row.state == Some(State::Live))
                {
                    found.state = Some(State::Retired);
                    found.since = Some(time);
                }
            }
            DeviceListRecord::Generation { .. } => {}
        }
    }
    let unlisted = listed.then_some(State::NotListed);
    let mut extra: Vec<DeviceId> = registered
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|id| rows.iter().all(|row| row.id != *id))
        .collect();
    extra.sort();
    extra.dedup();
    rows.extend(extra.into_iter().map(|id| row(id, unlisted)));
    if rows.iter().all(|row| row.id != me) {
        rows.push(row(me, unlisted));
    }
    let names = store.device_names()?;
    let waiting: Vec<DeviceId> = store
        .device_change_intents()?
        .into_iter()
        .filter(|intent| intent.change == DeviceChange::Remove)
        .map(|intent| intent.device)
        .collect();
    let shorts = short_ids(&rows.iter().map(|row| row.id).collect::<Vec<_>>());
    for (row, short) in rows.iter_mut().zip(shorts) {
        row.name = names.get(&row.id).cloned();
        row.removal_waiting = waiting.contains(&row.id) && row.state != Some(State::Removed);
        row.short_id = short;
    }
    Ok((listed, rows))
}

fn short_ids(ids: &[DeviceId]) -> Vec<String> {
    DeviceId::short_ids(ids)
}

/// A removed device that a shared project still counts, as the store last
/// synced them: the project's roster holds no device cut for it yet
/// (encryption specification, "Device cuts in shared projects").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncut {
    pub project: tracker_core::ProjectId,
    /// The project is this account's own, whose device writes the cut. In
    /// another's, the device is this account's and the project waits for
    /// its owner's device.
    pub own: bool,
    pub account: SyncAccountId,
    /// As messages name it: the name and the start of the ID of one of this
    /// account's devices, and the start alone of another account's, whose
    /// names only that account sees.
    pub label: String,
}

/// The removed devices that the shared projects here still count: in this
/// account's own projects, those of this account and of every current
/// member that this device read; in other people's, this account's. Left
/// projects, and those whose owner removed this account, no longer sync.
pub fn uncut_devices(store: &Store) -> anyhow::Result<Vec<Uncut>> {
    use std::collections::HashSet;

    use tracker_store::{RosterRecord, SharedRole};

    let Some(enrollment) = store.enrollment()? else {
        return Ok(Vec::new());
    };
    let me = SyncAccountId::from_bytes(enrollment.account_id);
    let removed: Vec<_> = store
        .removed_projects()?
        .into_iter()
        .map(|removed| removed.project)
        .collect();
    let names = store.device_names()?;
    let mut uncut = Vec::new();
    for shared in store.shared_projects()? {
        let own = match shared.role {
            SharedRole::Own => true,
            SharedRole::Joined { left: false } => false,
            SharedRole::Joined { left: true } => continue,
        };
        if removed.contains(&shared.project) {
            continue;
        }
        let mut cut = HashSet::new();
        for entry in store.roster_entries(shared.owner, &shared.stream)? {
            if let RosterRecord::DeviceCut {
                account, device, ..
            } = entry.record
            {
                cut.insert((account, device));
            }
        }
        let current = |account| -> anyhow::Result<bool> {
            Ok(store
                .membership(shared.owner, &shared.stream, account)?
                .last()
                .is_some_and(|range| range.last.is_none()))
        };
        let accounts = if own {
            let mut accounts = Vec::new();
            for member in store.roster_members(shared.owner, &shared.stream)? {
                if member.account == me || current(member.account)? {
                    accounts.push(member.account);
                }
            }
            accounts
        } else if current(me)? {
            vec![me]
        } else {
            Vec::new()
        };
        for account in accounts {
            let mut listed = Vec::new();
            let mut gone = Vec::new();
            for entry in store.device_list_entries(account)? {
                match entry.record {
                    DeviceListRecord::Add { device, .. } => listed.push(device),
                    DeviceListRecord::Remove { device, .. } => gone.push(device),
                    DeviceListRecord::Retire { .. } | DeviceListRecord::Generation { .. } => {}
                }
            }
            let shorts = short_ids(&listed);
            for device in gone {
                if cut.contains(&(account, device)) {
                    continue;
                }
                let short = listed
                    .iter()
                    .position(|listed| *listed == device)
                    .map_or_else(|| device.to_simple_string(), |at| shorts[at].clone());
                let label = match names.get(&device).filter(|_| account == me) {
                    Some(name) => format!("{name} ({short})"),
                    None => short,
                };
                uncut.push(Uncut {
                    project: shared.project,
                    own,
                    account,
                    label,
                });
            }
        }
    }
    Ok(uncut)
}

/// The device that `input` names: a name, whatever its letter case, or else
/// the start of an ID. An unknown device exits 3 and one that `input` fits
/// twice exits 4, as for people and task ID prefixes, naming the candidates.
pub fn resolve<'a>(rows: &'a [Row], input: &str) -> anyhow::Result<&'a Row> {
    let input = input.trim();
    if input.is_empty() {
        return Err(AppError::usage(
            "name a device by the start of its ID or by its name, as tracker sync devices shows them",
        )
        .into());
    }
    let wanted = tracker_core::fold_name(input);
    let mut matches: Vec<&Row> = rows
        .iter()
        .filter(|row| {
            row.name
                .as_deref()
                .is_some_and(|name| tracker_core::fold_name(name) == wanted)
        })
        .collect();
    if matches.is_empty() {
        let hex = input.replace('-', "").to_ascii_lowercase();
        if hex.len() <= 32 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            matches = rows
                .iter()
                .filter(|row| row.id.to_simple_string().starts_with(&hex))
                .collect();
        }
    }
    let list = |rows: &[&Row]| {
        rows.iter()
            .map(|row| row.label())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match matches.as_slice() {
        [row] => Ok(row),
        [] => Err(AppError::not_found(format!(
            "the account has no device {input:?}; its devices are {}, as tracker sync devices lists them",
            list(&rows.iter().collect::<Vec<_>>())
        ))
        .into()),
        several => Err(AppError::conflict(format!(
            "device {input:?} is ambiguous: {}; name it by the start of its ID",
            list(several)
        ))
        .into()),
    }
}

/// This device's state, when it does not sync because of the device list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnState {
    Removed { time: u64 },
    Retired { time: u64 },
    NotListed,
}

impl OwnState {
    pub const fn state(self) -> State {
        match self {
            Self::Removed { .. } => State::Removed,
            Self::Retired { .. } => State::Retired,
            Self::NotListed => State::NotListed,
        }
    }

    pub const fn since(self) -> Option<u64> {
        match self {
            Self::Removed { time } | Self::Retired { time } => Some(time),
            Self::NotListed => None,
        }
    }

    /// What happened, in the words of the specification.
    pub fn message(self) -> String {
        match self {
            Self::Removed { time } => format!(
                "this device was removed from your account on {}; its tasks stay here and no longer sync",
                date(time)
            ),
            Self::Retired { time } => format!(
                "this device retired from your account on {}; its tasks stay here and no longer sync",
                date(time)
            ),
            Self::NotListed => {
                "this device is enrolled but not on the account's device list, so it does not sync"
                    .to_owned()
            }
        }
    }

    /// What to do about it, with `relay`, the recorded relay.
    pub fn fix(self, relay: &str) -> String {
        match self {
            Self::Removed { .. } | Self::Retired { .. } => format!(
                "to sync this store again, join the account again as a new device, with the recovery phrase: tracker sync enable --relay {relay} --join"
            ),
            Self::NotListed => format!(
                "join again with the recovery phrase to finish adding it: tracker sync enable --relay {relay} --join"
            ),
        }
    }
}

/// This device's state, if the device list keeps it from syncing: removed
/// or retired, which turned sync off, or enrolled and not on the list.
pub fn own_state(store: &Store) -> anyhow::Result<Option<OwnState>> {
    let Some(enrollment) = store.enrollment()? else {
        return Ok(None);
    };
    Ok(match store.own_device_state()? {
        Some(OwnDeviceState::Removed { time, .. }) => Some(OwnState::Removed { time }),
        Some(OwnDeviceState::Retired { time, .. }) => Some(OwnState::Retired { time }),
        Some(OwnDeviceState::NotListed) if enrollment.state == EnrollmentState::Enrolled => {
            Some(OwnState::NotListed)
        }
        _ => None,
    })
}

/// A list time, in seconds since 1970, as a local date in the `date_format`
/// setting.
pub fn date(time: u64) -> String {
    date_in(time, jiff::tz::TimeZone::system())
}

fn date_in(time: u64, zone: jiff::tz::TimeZone) -> String {
    i64::try_from(time)
        .ok()
        .and_then(|time| jiff::Timestamp::from_second(time).ok())
        .map_or_else(
            || time.to_string(),
            |stamp| crate::format_date(stamp.to_zoned_datetime(zone).date()),
        )
}

/// A list time as RFC 3339, for JSON.
pub fn rfc3339(time: u64) -> Option<String> {
    i64::try_from(time)
        .ok()
        .and_then(|time| jiff::Timestamp::from_second(time).ok())
        .map(|stamp| stamp.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(byte: u8, rest: u8) -> DeviceId {
        let mut bytes = [rest; 16];
        bytes[0] = byte;
        DeviceId::from_bytes(bytes)
    }

    fn rows_of(ids: &[(DeviceId, Option<&str>)]) -> Vec<Row> {
        let shorts = short_ids(&ids.iter().map(|(id, _)| *id).collect::<Vec<_>>());
        ids.iter()
            .zip(shorts)
            .map(|((id, name), short_id)| Row {
                id: *id,
                name: name.map(str::to_owned),
                state: Some(State::Live),
                added: None,
                since: None,
                current: false,
                removal_waiting: false,
                short_id,
            })
            .collect()
    }

    /// Near midnight UTC the local date is another day, and that is the one
    /// every message gives.
    #[test]
    fn a_list_time_is_worded_as_a_local_date() {
        // 2026-12-24T23:30:00Z and 2026-12-25T00:30:00Z.
        let late = 1_798_155_000;
        let early = late + 3_600;
        let zone = |hours| jiff::tz::TimeZone::fixed(jiff::tz::offset(hours));
        assert_eq!(date_in(late, zone(0)), "2026-12-24");
        assert_eq!(date_in(late, zone(1)), "2026-12-25");
        assert_eq!(date_in(early, zone(0)), "2026-12-25");
        assert_eq!(date_in(early, zone(-5)), "2026-12-24");
        assert_eq!(
            OwnState::Removed { time: late }.message(),
            format!(
                "this device was removed from your account on {}; its tasks stay here and no longer sync",
                date(late)
            )
        );
    }

    #[test]
    fn short_ids_grow_only_until_they_differ() {
        let ids = [id(0xab, 1), id(0xab, 2), id(0xcd, 1)];
        let shorts = short_ids(&ids);
        assert_eq!(shorts[0], "ab010101");
        assert_eq!(shorts[2], "cd010101");
        // The first two share 8 digits, then differ.
        let mut a = [1u8; 16];
        a[0] = 0xab;
        let mut b = a;
        b[15] = 2;
        let shorts = short_ids(&[DeviceId::from_bytes(a), DeviceId::from_bytes(b)]);
        assert_eq!(shorts[0].len(), 32);
        assert_ne!(shorts[0], shorts[1]);
    }

    #[test]
    fn a_device_is_named_by_its_name_or_an_id_prefix() {
        let rows = rows_of(&[
            (id(0xab, 1), Some("MacBook")),
            (id(0xcd, 1), Some("Mac mini")),
            (id(0xce, 1), Some("mac mini")),
        ]);
        assert_eq!(resolve(&rows, "macbook").expect("name").id, id(0xab, 1));
        assert_eq!(resolve(&rows, "AB01").expect("prefix").id, id(0xab, 1));
        let ambiguous = resolve(&rows, "Mac Mini").expect_err("two names");
        assert_eq!(crate::AppError::exit_code(&ambiguous), 4);
        assert!(ambiguous.to_string().contains("cd010101"), "{ambiguous}");
        let ambiguous = resolve(&rows, "c").expect_err("two prefixes");
        assert_eq!(crate::AppError::exit_code(&ambiguous), 4);
        let unknown = resolve(&rows, "ff").expect_err("unknown");
        assert_eq!(crate::AppError::exit_code(&unknown), 3);
        assert!(
            unknown.to_string().contains("MacBook (ab010101)"),
            "{unknown}"
        );
        let empty = resolve(&rows, " ").expect_err("empty");
        assert_eq!(crate::AppError::exit_code(&empty), 2);
    }
}
