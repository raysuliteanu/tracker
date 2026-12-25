//! The versioned JSON output (`--json`), whose types also generate
//! `docs/json-schema.json`.

use std::collections::BTreeMap;

use schemars::{JsonSchema, schema_for};
use serde::Serialize;
use tracker_core::{
    AccountId, Project, ProjectId, RankedTask, RecurrenceRule, Task, TaskId, TaskNames,
};

const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Serialize, JsonSchema)]
pub struct JsonResult {
    pub schema_version: u32,
    pub result: ResultData,
}

impl JsonResult {
    pub fn new(result: ResultData) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            result,
        }
    }
}

/// One label, as `labels` lists it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LabelJson {
    pub label: String,
    /// How many tasks have the label, in any status.
    pub tasks: u64,
}

/// One device of the account, as `sync devices` lists it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DeviceJson {
    /// The device's ID in the sync account.
    pub id: String,
    /// The start of the ID that text output shows, which names the device on
    /// the command line.
    pub short_id: String,
    /// The person's name for the device, from the account's keyring; null
    /// without one.
    pub name: Option<String>,
    /// Whether this is the device running the command.
    pub current: bool,
    /// Its state on the account's device list: `live`, `retired`, `removed`,
    /// or `not_listed` for a device that is enrolled and not on the list.
    /// Null when the account has no device list.
    pub state: Option<String>,
    /// When the list added it, RFC 3339.
    pub added: Option<String>,
    /// When it retired or was removed, RFC 3339.
    pub state_since: Option<String>,
    /// Whether this device began removing it and the removal is not
    /// finished.
    pub removal_waiting: bool,
}

/// `sync devices remove`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DeviceRemovedJson {
    pub device: String,
    pub short_id: String,
    pub name: Option<String>,
    /// `removed`; `already_removed`, which changed nothing; or `waiting`:
    /// the relay could not be reached, and the removal is not finished.
    pub outcome: String,
    /// How many of its changes the account keeps: those its device manifest
    /// lists. Only with `removed`.
    pub changes: Option<u64>,
    /// When the list removed it, RFC 3339. Only with `already_removed`.
    pub removed_at: Option<String>,
    /// With `waiting`: whether the next sync can finish it without the
    /// recovery phrase.
    pub finishes_without_phrase: Option<bool>,
    /// What the removal does not do, and what to do next.
    pub warnings: Vec<String>,
}

/// `sync devices retire`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DeviceRetiredJson {
    pub device: String,
    /// `retired`, or `waiting`: the relay could not be reached, and the next
    /// sync finishes it.
    pub outcome: String,
    /// When it retired, RFC 3339. Only with `retired`.
    pub retired_at: Option<String>,
    /// Changes the relay would not take, which stay on this device only.
    pub unsent: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ResultData {
    Task(Box<TaskJson>),
    TaskDetails(Box<TaskDetailsJson>),
    Activity(ActivityJson),
    Tasks(Vec<RankedTaskJson>),
    Labels(Vec<LabelJson>),
    Projects(Vec<ProjectSummaryJson>),
    Moved(Vec<MovedTaskJson>),
    Project(ProjectJson),
    Paths(PathsJson),
    Message {
        message: String,
        /// Only from `sync repair`: what it did in shared projects.
        #[serde(flatten)]
        repair: Option<RepairJson>,
    },
    Config {
        values: BTreeMap<String, String>,
    },
    ConfigValue {
        key: String,
        value: String,
    },
    Dependencies {
        task: String,
        dependencies: Vec<DependencyJson>,
    },
    Devices {
        devices: Vec<DeviceJson>,
        /// Whether the account has a device list. Without one, no device can
        /// be removed or retire until it is created.
        device_list: bool,
    },
    DeviceRemoved(DeviceRemovedJson),
    DeviceRetired(DeviceRetiredJson),
    DaemonStatus {
        running: bool,
        pid: Option<u32>,
        /// The running daemon's version, such as `0.1.0+3da64d5`; null when
        /// it is not running or too old to report it.
        version: Option<String>,
    },
    SyncStatus {
        /// `never_enabled`, `enrolling`, `enabled` or `disabled`.
        state: String,
        relay: Option<String>,
        /// RFC 3339.
        last_success: Option<String>,
        last_error: Option<String>,
        /// What the last sync, which otherwise succeeded, waits for, as a
        /// shared project that waits for its owner's device after a removal.
        waiting: Option<String>,
        /// Local changes waiting to upload.
        pending: u64,
        quarantined: u64,
        rejected: u64,
        /// This device on the account's device list: `live`, `retired`,
        /// `removed` or `not_listed`. Null when the account has no device
        /// list.
        device_state: Option<String>,
        /// When this device retired or was removed, RFC 3339.
        device_state_since: Option<String>,
        /// The IDs of devices whose removal this device began and has not
        /// finished.
        device_removals_waiting: Vec<String>,
    },
    Synced {
        pushed: usize,
        pulled: usize,
        /// Ops held because their device's clock is more than a day ahead.
        quarantined: usize,
        /// Records kept but not applied.
        rejected: usize,
        /// Local changes larger than the relay accepts, which stay unsent
        /// until the relay's limit is raised.
        too_large: usize,
        /// The IDs of devices whose removal this sync finished.
        devices_removed: Vec<String>,
        /// The IDs of devices whose removal is still not finished.
        device_removals_waiting: Vec<String>,
    },
    SyncEnabled {
        relay: String,
        joined: bool,
        /// The new account's recovery phrase, shown only once.
        #[serde(skip_serializing_if = "Option::is_none")]
        phrase: Option<String>,
        /// The new name of this device's own Inbox, if joining renamed it.
        #[serde(skip_serializing_if = "Option::is_none")]
        renamed_inbox: Option<String>,
    },
    /// `share id`.
    ShareId {
        /// This person's share code, in full. Public.
        share_code: String,
        /// What the text output says besides the code, such as the notice to
        /// upgrade every device before sharing.
        warnings: Vec<String>,
    },
    /// `share invite`.
    Invited(InvitedJson),
    /// `share invites`.
    Invitations(InvitationsJson),
    /// `share accept`.
    Joined(JoinedJson),
    /// `share members`.
    Members(MembersJson),
    /// `share remove`.
    Removed(RemovedJson),
    /// `share leave`.
    Left {
        project: String,
        project_name: String,
        /// Local changes to the project that wait until a rejoin.
        unsent: usize,
    },
    /// `share rejoin`.
    Rejoined {
        project: String,
        project_name: String,
        /// Changes pulled from the project's stream.
        pulled: usize,
    },
    /// `doctor`.
    Doctor(DoctorJson),
    /// `share alias`: the key a project shared with you has here.
    Alias {
        project: String,
        project_name: String,
        /// The key its owner gave it.
        owner_key: Option<String>,
        /// The key it has in this store instead, if any.
        alias: Option<String>,
    },
}

/// What `doctor` found.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DoctorJson {
    /// This tracker's version, such as `0.1.0`.
    pub version: String,
    /// The commit it was built from; null if unknown.
    pub commit: Option<String>,
    /// The operating system and processor, such as `macos` and `aarch64`.
    pub os: String,
    pub arch: String,
    /// True with `--offline`: the checks that contact the relay were skipped.
    pub offline: bool,
    /// True with `--redact`: the relay's address and share codes are hidden.
    pub redacted: bool,
    /// One per line of the text output, in its order.
    pub checks: Vec<DoctorCheckJson>,
    /// How many checks have each status; `failed` above 0 means exit code 1.
    pub failed: usize,
    pub warnings: usize,
    pub skipped: usize,
}

/// One check of `doctor`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DoctorCheckJson {
    /// What was checked, such as `store` or `relay`.
    pub area: String,
    /// `ok`, `warn`, `fail`, or `skip` when it did not apply or could not
    /// run.
    pub status: String,
    pub message: String,
    /// What to do about it, as a command where there is one; null when
    /// nothing needs doing.
    pub fix: Option<String>,
}

/// What `share invite` did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct InvitedJson {
    pub project: String,
    pub project_name: String,
    pub key: Option<String>,
    /// The invitee's share code, in full.
    pub share_code: String,
    /// The invitee's person ID.
    pub person: String,
    /// False when the person was on the project's roster already: the
    /// invitation was sent again.
    pub added: bool,
    /// `posted` once the invitation is in the invitee's mailbox; an earlier
    /// step (`intended`, `entry_appended`, `invite_emitted`, `sealed`) is
    /// finished by the next sync.
    pub step: String,
    /// The warnings the text output prints: the invitee reads the whole
    /// project and its history, `share remove` withdraws the invitation,
    /// and every device must be upgraded before sharing.
    pub warnings: Vec<String>,
}

/// `share invites`: invitations to answer, and those sent and not accepted.
#[derive(Debug, Serialize, JsonSchema)]
pub struct InvitationsJson {
    pub received: Vec<ReceivedInvitationJson>,
    pub sent: Vec<SentInvitationJson>,
}

/// An invitation waiting for an answer. Its project and owner names are what
/// the sender claims, and are not verified until it is accepted.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ReceivedInvitationJson {
    /// What `share accept` and `share decline` take.
    pub number: usize,
    /// The sender's share code, in full: compare it with the one the person
    /// gave you.
    pub sender_code: String,
    /// True when the sender owns a project you joined already, so accepting
    /// needs no `--from`.
    pub verified: bool,
    /// The project's ID, name and owner's name; null if this account's key
    /// cannot open the invitation.
    pub project: Option<String>,
    pub project_name: Option<String>,
    pub owner_name: Option<String>,
    /// Unix milliseconds when this device first saw it.
    pub seen_at: u64,
}

/// An invitation this account sent whose invitee has not accepted yet.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SentInvitationJson {
    pub project: String,
    pub project_name: Option<String>,
    pub key: Option<String>,
    /// The invitee's share code, in full.
    pub share_code: String,
    /// The start of the invitee's share code, as the text output shows it.
    pub code_start: String,
    pub person: String,
    /// As in `invited`.
    pub step: String,
}

/// What `share accept` did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct JoinedJson {
    pub project: String,
    /// The names the invitation carried, now verified as the owner's.
    pub project_name: String,
    pub owner_name: String,
    pub owner_code: String,
    /// The project's key here: a local alias when another project here has
    /// the owner's key; null until the project's changes arrive.
    pub key: Option<String>,
    /// The owner's key, when `key` is a local alias. Present only then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_key: Option<String>,
    /// Tasks in the project after the first pull.
    pub tasks: usize,
    /// True when this account had joined already, as from another device.
    pub already_joined: bool,
    /// False while the project does not show your name yet; a later sync
    /// says it.
    pub name_said: bool,
}

/// `share members`: the people of a shared project, the owner first. Empty
/// for a project that is not shared.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MembersJson {
    pub project: String,
    pub project_name: String,
    /// Your person ID, as in a task's `assignee`; null before this store's
    /// first change.
    pub me: Option<String>,
    pub people: Vec<MemberJson>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MemberJson {
    /// The person ID, as in a task's `assignee`.
    pub person: String,
    /// The display name they gave the project; null until they accept.
    pub name: Option<String>,
    pub share_code: String,
    pub me: bool,
    pub owner: bool,
    /// `owner`, `invited` (not accepted yet), `accepted`, `left` or
    /// `removed` (by the owner, or an invitation withdrawn).
    pub state: String,
}

/// What `share remove` did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RemovedJson {
    pub project: String,
    pub project_name: String,
    pub key: Option<String>,
    /// The removed person's ID, as in a task's `assignee`.
    pub person: String,
    /// Their display name; null if they never accepted.
    pub name: Option<String>,
    /// Their share code, in full.
    pub share_code: String,
    /// True when they had not accepted: their invitation was withdrawn.
    pub invitation: bool,
    /// False when the relay could not be reached partway: the next sync
    /// finishes the removal.
    pub complete: bool,
    /// Their pending, active and waiting tasks that are now unassigned.
    pub unassigned: usize,
    /// The other people who were sent the project's new key.
    pub key_updates: usize,
    /// What the text output says besides the counts, such as the notice to
    /// upgrade every device.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TaskJson {
    pub id: String,
    /// Readable name such as `TRK-12`. Null until the task has been numbered.
    pub name: Option<String>,
    pub project: String,
    pub title: String,
    pub notes: Option<String>,
    pub status: String,
    pub due: Option<String>,
    pub priority: Option<String>,
    pub labels: Vec<String>,
    pub assignee: Option<String>,
    /// The assignee as lists name people: `me`, a display name, the start of
    /// a share code, or an unknown person; null when unassigned.
    pub assignee_name: Option<String>,
    /// True when the task is assigned to you, whatever your display name.
    pub assigned_to_me: bool,
    /// The person ID of who created the task: the actor of its first
    /// `task.create`. In every project, shared or not. Null only for a task
    /// whose create this store does not hold, which a task it shows has.
    pub created_by: Option<String>,
    /// The creator as lists name people, as `assignee_name`.
    pub created_by_name: Option<String>,
    /// True when you created the task, under any ID you have had.
    pub created_by_me: bool,
    pub created: u64,
    pub started: Option<u64>,
    pub completed: Option<u64>,
    pub explicit_position: Option<String>,
    pub recurrence: Option<RecurrenceJson>,
    pub occurrence_created: Option<String>,
}

/// How a person is named in JSON: as lists name them, and whether it is me.
pub type PersonNamer<'a> = dyn Fn(ProjectId, AccountId) -> (String, bool) + 'a;

/// How task JSON names tasks, by their names here, and people.
pub struct Names<'a> {
    pub tasks: TaskNames,
    pub person: Box<PersonNamer<'a>>,
    /// The view's creators, by task.
    pub creators: &'a BTreeMap<TaskId, AccountId>,
}

impl Names<'_> {
    /// The assignee's `assignee_name` and `assigned_to_me`.
    fn assignee(&self, task: &Task) -> (Option<String>, bool) {
        task.assignee.map_or((None, false), |id| {
            let (name, me) = (self.person)(task.project, id);
            (Some(name), me)
        })
    }

    /// The creator's `created_by`, `created_by_name` and `created_by_me`.
    fn creator(&self, task: &Task) -> (Option<String>, Option<String>, bool) {
        self.creators
            .get(&task.id)
            .map_or((None, None, false), |id| {
                let (name, me) = (self.person)(task.project, *id);
                (Some(id.to_string()), Some(name), me)
            })
    }
}

impl TaskJson {
    pub fn new(task: &Task, names: &Names<'_>) -> Self {
        let (assignee_name, assigned_to_me) = names.assignee(task);
        let (created_by, created_by_name, created_by_me) = names.creator(task);
        Self {
            id: task.id.to_string(),
            name: names.tasks.name(task.id),
            project: task.project.to_string(),
            title: task.title.clone(),
            notes: task.notes.clone(),
            status: task.status.as_str().to_owned(),
            due: task.due.map(|date| date.to_string()),
            priority: task.priority.map(|priority| priority.as_str().to_owned()),
            labels: task.labels.iter().cloned().collect(),
            assignee: task.assignee.map(|id| id.to_string()),
            assignee_name,
            assigned_to_me,
            created_by,
            created_by_name,
            created_by_me,
            created: task.created,
            started: task.started,
            completed: task.completed,
            explicit_position: task.explicit_position.clone(),
            recurrence: task.recurrence.as_ref().map(RecurrenceJson::from),
            occurrence_created: task.occurrence_created.map(|id| id.to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecurrenceJson {
    Daily,
    Weekly { weekdays: Vec<String> },
    Monthly { day: u8 },
    EveryNDays { days: u32 },
}

impl From<&RecurrenceRule> for RecurrenceJson {
    fn from(rule: &RecurrenceRule) -> Self {
        match rule {
            RecurrenceRule::Daily => Self::Daily,
            RecurrenceRule::Weekly { weekdays } => Self::Weekly {
                weekdays: weekdays
                    .iter()
                    .map(|weekday| format!("{weekday:?}").to_lowercase())
                    .collect(),
            },
            RecurrenceRule::Monthly { day } => Self::Monthly { day: *day },
            RecurrenceRule::EveryNDays { days } => Self::EveryNDays { days: *days },
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DependencyJson {
    pub id: String,
    pub name: Option<String>,
    pub title: String,
    pub status: String,
    pub state: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BlockerJson {
    pub id: String,
    pub name: Option<String>,
    pub title: String,
    /// The person ID the blocker is assigned to, as in a task's `assignee`.
    pub assignee: Option<String>,
    /// As in a task.
    pub assignee_name: Option<String>,
    /// As in a task.
    pub assigned_to_me: bool,
    /// The person ID of who created the blocker, as in a task.
    pub created_by: Option<String>,
    /// As in a task.
    pub created_by_name: Option<String>,
    /// As in a task.
    pub created_by_me: bool,
}

impl BlockerJson {
    pub fn new(task: &Task, names: &Names<'_>) -> Self {
        let (assignee_name, assigned_to_me) = names.assignee(task);
        let (created_by, created_by_name, created_by_me) = names.creator(task);
        Self {
            id: task.id.to_string(),
            name: names.tasks.name(task.id),
            title: task.title.clone(),
            assignee: task.assignee.map(|id| id.to_string()),
            assignee_name,
            assigned_to_me,
            created_by,
            created_by_name,
            created_by_me,
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TaskDetailsJson {
    #[serde(flatten)]
    pub task: TaskJson,
    pub project_name: String,
    pub dependencies: Vec<DependencyJson>,
    pub blocked_by: Vec<BlockerJson>,
    /// IDs of the copies made when this task was moved to another project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_to: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MovedTaskJson {
    /// ID of the original task, which is now cancelled.
    pub from: String,
    #[serde(flatten)]
    pub task: TaskJson,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RankedTaskJson {
    #[serde(flatten)]
    pub task: TaskJson,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub factors: Vec<FactorJson>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<BlockerJson>,
}

impl RankedTaskJson {
    pub fn plain(task: &Task, names: &Names<'_>) -> Self {
        Self {
            task: TaskJson::new(task, names),
            score: None,
            factors: Vec::new(),
            blocked_by: Vec::new(),
        }
    }

    pub fn ranked(task: &RankedTask<'_>, names: &Names<'_>) -> Self {
        Self {
            task: TaskJson::new(task.task, names),
            score: Some(task.score),
            factors: task
                .factors
                .iter()
                .map(|factor| FactorJson {
                    name: format!("{:?}", factor.name).to_lowercase(),
                    value: factor.value.clone(),
                    contribution: factor.contribution,
                })
                .collect(),
            blocked_by: task
                .open_blockers
                .iter()
                .map(|blocker| BlockerJson::new(blocker, names))
                .collect(),
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FactorJson {
    pub name: String,
    pub value: String,
    pub contribution: i32,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectJson {
    pub id: String,
    /// Prefix of the project's task names here: a shared project's local
    /// alias, if it has one.
    pub key: Option<String>,
    /// For a shared project whose `key` is a local alias, because another
    /// project here has its owner's key: that key. Present only then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_key: Option<String>,
    pub name: String,
    pub owner: String,
    pub ranking: String,
    pub archived: bool,
    /// True when the project has other people: you shared it, or it is
    /// shared with you. As this device last synced.
    pub shared: bool,
    /// `member` for a project shared with you by its owner, else `owner`.
    pub role: String,
    /// How many people the project's roster lists, you included: 1 for a
    /// project that is not shared. It counts those invited and not accepted
    /// yet, and those who left, who can rejoin.
    pub people: u64,
}

/// How a project is shared here, as this device last synced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSharing {
    pub shared: bool,
    /// Shared with this account by its owner.
    pub member: bool,
    pub people: u64,
}

impl ProjectSharing {
    pub const NOT_SHARED: Self = Self {
        shared: false,
        member: false,
        people: 1,
    };
}

impl ProjectJson {
    /// The project as shown here, by its local alias if it has one.
    pub fn here(
        project: &Project,
        aliases: &std::collections::BTreeMap<tracker_core::ProjectId, String>,
        sharing: ProjectSharing,
    ) -> Self {
        match aliases.get(&project.id) {
            Some(alias) => Self {
                key: Some(alias.clone()),
                owner_key: project.key.clone(),
                ..Self::new(project, sharing)
            },
            None => Self::new(project, sharing),
        }
    }

    pub fn new(project: &Project, sharing: ProjectSharing) -> Self {
        Self {
            id: project.id.to_string(),
            key: project.key.clone(),
            owner_key: None,
            name: project.name.clone(),
            owner: project.owner.to_string(),
            ranking: match project.ranking {
                tracker_core::RankingMode::Computed => "computed".to_owned(),
                tracker_core::RankingMode::Explicit => "explicit".to_owned(),
            },
            archived: project.archived,
            shared: sharing.shared,
            role: if sharing.member { "member" } else { "owner" }.to_owned(),
            people: sharing.people,
        }
    }
}

/// One project, as `project list` shows it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectSummaryJson {
    #[serde(flatten)]
    pub project: ProjectJson,
    /// True for the project that `add` uses without `--project`.
    pub default: bool,
    /// Tasks that are pending, active or waiting.
    pub open_tasks: u64,
    /// Tasks in any status.
    pub tasks: u64,
    /// True for a shared project you left; present only then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left: bool,
    /// True for a shared project its owner removed you from; present only
    /// then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PathsJson {
    pub config: String,
    pub database: String,
    /// The `.tracker.toml` that sets the project here, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
    /// The project that file names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// A task's or a project's activity log, as `activity` shows it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ActivityJson {
    /// The project whose log this is, or the task's project.
    pub project: String,
    pub project_name: String,
    /// The task whose log this is; null for a project's log.
    pub task: Option<String>,
    pub task_name: Option<String>,
    /// Oldest first by clock; with `--limit`, only the most recent.
    pub entries: Vec<ActivityEntryJson>,
}

/// One op and what it changed.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ActivityEntryJson {
    #[serde(flatten)]
    pub by: ActivityOpJson,
    /// The op's kind, such as `task.set`, and its version.
    pub op_kind: String,
    pub op_version: u16,
    /// The project the op belongs to.
    pub project: String,
    /// The changes in words, with a note on each value that a change from
    /// another device replaced. Text values are complete.
    pub description: String,
    pub changes: Vec<ActivityChangeJson>,
}

/// Who made an op, when and on which device.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ActivityOpJson {
    /// The op's ID.
    pub op: String,
    /// The op's clock: Unix milliseconds, and a counter that orders ops of
    /// one millisecond.
    pub time: u64,
    pub counter: u32,
    /// The person the op is attributed to.
    pub actor: String,
    /// The actor as lists name people: `me`, a display name, or a share code.
    pub actor_name: String,
    pub device: String,
    /// Present when the op was uploaded by someone other than its actor, as
    /// when a shared project's owner uploads a change in a member's name:
    /// the person whose device signed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signer: Option<ActivitySignerJson>,
}

/// The person who signed an op that names someone else as its actor.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ActivitySignerJson {
    /// Their person ID.
    pub person: String,
    /// As `actor_name` names people.
    pub person_name: String,
    /// Their sync account ID, in hexadecimal.
    pub account: String,
}

/// One change of an op. `change` says which; `from` is the value before,
/// absent when no earlier change set the field, and `to` the value set.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ActivityChangeJson {
    #[serde(flatten)]
    pub change: ChangeJson,
    /// The task the change is about, if any.
    pub task: Option<String>,
    pub task_name: Option<String>,
    pub description: String,
    /// For a value that is no longer current, the op that replaced it, next
    /// by clock. From another device, it may have won a conflict.
    pub replaced_by: Option<ActivityOpJson>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum ChangeJson {
    ProjectCreated {
        name: String,
        key: Option<String>,
    },
    ProjectField {
        field: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<serde_json::Value>,
        to: serde_json::Value,
    },
    TaskCreated {
        title: String,
        /// The original task, when this one was created by moving it.
        moved_from: Option<String>,
    },
    TaskField {
        field: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<serde_json::Value>,
        to: serde_json::Value,
    },
    LabelAdded {
        label: String,
    },
    LabelRemoved {
        label: String,
    },
    DependencyAdded {
        blocker: String,
        blocker_name: Option<String>,
        /// Deactivated to resolve a cycle.
        dropped: bool,
    },
    DependencyRemoved {
        blocker: String,
        blocker_name: Option<String>,
    },
    /// The task was moved: `copy` is the new task in `project`.
    MovedTo {
        copy: String,
        copy_name: Option<String>,
        project: String,
    },
    PersonField {
        person: String,
        person_name: String,
        field: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<serde_json::Value>,
        to: serde_json::Value,
        /// Present and true on the person's first change in the project:
        /// an invitee accepting, or the owner sharing it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        joined: bool,
    },
    PersonInvited {
        person: String,
        person_name: String,
        /// The sync account invited, as hexadecimal.
        account: String,
    },
    PersonRemoved {
        person: String,
        person_name: String,
        /// The sync account removed, as hexadecimal.
        account: String,
    },
    /// An op this version cannot read: see `op_kind` and `op_version`.
    Unknown,
}

/// What `sync repair` did beyond the account's own projects.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairJson {
    /// The relay held no key bundle for this account, so repair published
    /// it again.
    pub key_bundle_published: bool,
    /// What went back of this account's own device list.
    pub device_list: RepairDeviceListJson,
    /// The device lists of the people this account shares projects with,
    /// as far as this device verified them.
    pub account_lists: Vec<RepairAccountListJson>,
    /// Each shared project this account syncs, own or joined.
    pub shared_projects: Vec<SharedRepairJson>,
}

/// The repair of one shared project.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SharedRepairJson {
    pub project: String,
    /// Null if this store does not hold the project's tasks yet.
    pub project_name: Option<String>,
    pub key: Option<String>,
    /// Whether this account owns the project.
    pub owner: bool,
    /// `repaired`; `waits_for_owner`, when the relay holds nothing of the
    /// project that this device may restore, or a removal waits for the
    /// owner's repair, and nothing was uploaded; `removed`, when the project
    /// removed this account, so nothing of it was restored; or `stopped`, on
    /// a relay fault named in `error`.
    pub outcome: String,
    pub error: Option<String>,
    /// Indexes of roster entries returned to the relay, unchanged.
    pub roster_entries_restored: Vec<u64>,
    /// Key epochs whose cut manifest was put back on the relay.
    pub manifests_restored: Vec<u32>,
    /// Removed devices whose list of the changes that still count in the
    /// project was put back on the relay.
    pub device_cut_manifests_restored: Vec<RepairDeviceJson>,
    /// Whether this owner's device finished a removal whose cut was
    /// missing, after returning the changes of the epoch it closes.
    pub removal_continued: bool,
    /// Devices the relay had forgotten, registered again.
    pub devices_registered: usize,
    /// Changes uploaded as their kept envelopes, unchanged.
    pub envelopes_uploaded: usize,
    /// This account's own changes with no kept envelope, sealed anew: only
    /// on the owner's devices.
    pub ops_sealed: usize,
    /// People whose invitations, not accepted yet, were posted again.
    pub invitations_reposted: Vec<RepairPersonJson>,
    /// People whose key updates, after a removal, were posted again: only on
    /// the owner's devices.
    pub key_updates_reposted: Vec<RepairPersonJson>,
    /// Changes held here whose ID the relay holds with another envelope;
    /// `person` signed the relay's.
    pub displaced: Vec<RepairOpJson>,
    /// Changes this device can neither upload nor seal; `person` is their
    /// stored signer.
    pub unrecoverable: Vec<RepairOpJson>,
    /// People whose changes, invitations and key updates wait for their own
    /// repair.
    pub waiting: Vec<RepairWaitingJson>,
}

/// An account that a repair names, with what this store knows of it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairPersonJson {
    /// The sync account ID, in hexadecimal.
    pub account: String,
    /// In full, when the project's roster lists the account.
    pub share_code: Option<String>,
    /// The person ID, when the roster lists the account.
    pub person: Option<String>,
    /// Their display name in the project, when they said one.
    pub name: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairOpJson {
    pub op: String,
    pub person: Option<RepairPersonJson>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairWaitingJson {
    #[serde(flatten)]
    pub person: RepairPersonJson,
    /// Their kept envelopes, not uploaded.
    pub envelopes: usize,
    /// Invitations to them, not posted.
    pub invitations: usize,
    /// Key updates to them, not posted.
    pub key_updates: usize,
}

/// What repair returned of this account's own device list.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairDeviceListJson {
    /// Indexes of the list's entries returned to the relay, unchanged.
    pub entries_restored: Vec<u64>,
    /// Removed devices whose list of the changes that count was put back
    /// on the relay.
    pub manifests_restored: Vec<String>,
}

/// What repair returned of another person's device list.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairAccountListJson {
    #[serde(flatten)]
    pub person: RepairPersonJson,
    /// Indexes of the list's entries returned to the relay, unchanged.
    pub entries_restored: Vec<u64>,
    /// `complete`, when the relay holds every entry this device verified;
    /// `waits_for_account`, when the rest, from entry `index`, waits for
    /// that person's own repair; `refused`, when the relay refuses entry
    /// `index`, which waits for that person's or the project owner's
    /// repair; or `stopped`, on a relay fault named in `error`.
    pub outcome: String,
    pub index: Option<u64>,
    pub error: Option<String>,
}

/// A removed device of a person in a shared project.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairDeviceJson {
    pub person: RepairPersonJson,
    pub device: String,
}

pub fn document_schema() -> schemars::Schema {
    schema_for!(JsonResult)
}
