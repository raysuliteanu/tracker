//! The write path every front end shares: a `Context` over the store, whose
//! `write` runs one command's checks and ops in a single transaction under
//! the local identity and clock, names new tasks, and calls the after-write
//! hook the binary registers to wake the sync daemon. Also resolves project
//! and task names as people type them.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use tracker_core::{
    AccountId, ActorId, DeviceId, HlcClock, Op, OpMeta, ProjectId, TaskId, View,
    assign_missing_names, default_project, ensure_inbox, would_lose,
};
use tracker_store::{Store, WriteTransaction};
use uuid::Uuid;

/// Called after each committed write with the database path and whether sync
/// is enabled, so the `tracker` binary can wake its daemon.
pub type AfterWrite = fn(&std::path::Path, bool);

// Set once by the binary rather than passed to every `Context::open`: only the
// `tracker` binary can start a daemon (it runs `tracker daemon run`), and the
// library must not depend on sync. Tests and other callers leave it unset.
static AFTER_WRITE: std::sync::OnceLock<AfterWrite> = std::sync::OnceLock::new();

/// Registers the hook every later write calls; the first call wins.
pub fn set_after_write(hook: AfterWrite) {
    let _ = AFTER_WRITE.set(hook);
}

pub struct Context {
    pub store: Store,
}

impl Context {
    pub fn open() -> anyhow::Result<Self> {
        let store = Store::open_default().context("open Tracker store")?;
        Ok(Self { store })
    }

    /// A context over a store the caller opened, such as one in a test.
    pub fn with_store(store: Store) -> Self {
        Self { store }
    }

    pub fn view(&self) -> anyhow::Result<View> {
        self.store.load_summary().context("load Tracker view")
    }

    /// The person this store writes ops as: its local account, or the person
    /// it adopted at enrollment. `None` until the store's first write.
    pub fn me(&self) -> anyhow::Result<Option<AccountId>> {
        Ok(self
            .store
            .local_identity()
            .context("load local identity")?
            .map(|(account, _)| account))
    }

    /// Runs one command's checks and changes under a single write lock. Nothing
    /// is stored if `change` fails. Names older projects and tasks first.
    pub fn write<T>(
        &mut self,
        change: impl FnOnce(&mut Writer<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        self.write_without_naming(|writer| {
            writer.assign_missing_names()?;
            change(writer)
        })
    }

    pub fn write_without_naming<T>(
        &mut self,
        change: impl FnOnce(&mut Writer<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let after_write = AFTER_WRITE.get().copied();
        let database = self.store.path().to_owned();
        // Read before the write locks the store; only the daemon needs it.
        let enabled = after_write.is_some()
            && self
                .store
                .enrollment()
                .ok()
                .flatten()
                .is_some_and(|enrollment| {
                    enrollment.state == tracker_store::EnrollmentState::Enrolled
                });
        let transaction = self.store.begin_write().context("lock Tracker store")?;
        let (account, device) = transaction
            .ensure_identity(
                AccountId::from(Uuid::new_v4()),
                DeviceId::from(Uuid::new_v4()),
            )
            .context("load local identity")?;
        let clock = transaction.last_hlc()?.map_or_else(
            || HlcClock::new(device),
            |last| HlcClock::resume(device, last),
        );
        let mut writer = Writer {
            transaction,
            account,
            device,
            clock,
        };
        let result =
            change(&mut writer).map_err(|error| crate::error::with_names(error, writer.view()))?;
        writer
            .transaction
            .commit()
            .context("commit Tracker operations")?;
        if let Some(after_write) = after_write {
            after_write(&database, enabled);
        }
        Ok(result)
    }

    /// Returns the view that has the Inbox, so a caller need not load it again.
    pub fn ensure_inbox(&mut self) -> anyhow::Result<View> {
        let view = self.view()?;
        // Once enrolled, the account's Inbox arrives by sync; never make another.
        if default_project(&view).is_some() || self.store.account_inbox()?.is_some() {
            return Ok(view);
        }
        self.write(|writer| writer.ensure_inbox())?;
        self.view()
    }

    pub fn project(&self, value: Option<&str>) -> anyhow::Result<ProjectId> {
        find_project(&self.view()?, value, self.store.account_inbox()?)
    }

    pub fn task(&self, value: &str) -> anyhow::Result<TaskId> {
        crate::ids::resolve_id(value, &self.view()?)
    }

    pub fn display_task(&self, task: TaskId) -> anyhow::Result<String> {
        Ok(crate::ids::DisplayIds::new(&self.view()?).get(task))
    }
}

pub struct Writer<'a> {
    transaction: WriteTransaction<'a>,
    account: AccountId,
    device: DeviceId,
    clock: HlcClock,
}

impl Writer<'_> {
    pub fn owner(&self) -> AccountId {
        self.account
    }

    pub fn view(&self) -> &View {
        self.transaction.view()
    }

    pub fn is_empty(&self) -> anyhow::Result<bool> {
        Ok(self.transaction.last_hlc()?.is_none())
    }

    pub fn next_meta(&mut self) -> anyhow::Result<OpMeta> {
        Ok(OpMeta {
            id: tracker_core::OpId::from(Uuid::now_v7()),
            device: self.device,
            actor: ActorId::from(self.account.into_uuid()),
            hlc: self
                .clock
                .tick(now_ms()?)
                .context("advance logical clock")?,
        })
    }

    pub fn append(&mut self, op: &Op) -> anyhow::Result<()> {
        // Never store a change that the fold would discard (§6.1).
        if self.transaction.has_accepted_future()?
            && would_lose(&self.transaction.view_with_meta()?, op)?
        {
            return Err(crate::error::AppError::conflict(
                "a change accepted from a device whose clock is ahead holds a newer value for this field; it cannot be changed until that time",
            )
            .into());
        }
        self.transaction
            .append(op, now_ms()?)
            .context("append Tracker operation")
    }

    pub fn assign_missing_names(&mut self) -> anyhow::Result<()> {
        let is_named = self
            .view()
            .projects
            .values()
            .all(|project| project.key.is_some())
            && self.view().tasks.values().all(|task| task.number.is_some());
        if is_named {
            return Ok(());
        }
        let view = self.view().clone();
        for op in assign_missing_names(&view, || self.next_meta())? {
            self.append(&op)?;
        }
        Ok(())
    }

    pub fn ensure_inbox(&mut self) -> anyhow::Result<()> {
        let meta = self.next_meta()?;
        let project = ProjectId::from(Uuid::new_v4());
        for op in ensure_inbox(self.view(), project, self.account, meta)? {
            self.append(&op)?;
        }
        Ok(())
    }

    pub fn project(&self, value: Option<&str>) -> anyhow::Result<ProjectId> {
        find_project(self.view(), value, self.transaction.account_inbox()?)
    }

    /// The account's Inbox, while sync is enabled.
    pub fn account_inbox(&self) -> anyhow::Result<Option<ProjectId>> {
        Ok(self.transaction.account_inbox()?)
    }

    pub fn task(&self, value: &str) -> anyhow::Result<TaskId> {
        crate::ids::resolve_id(value, self.view())
    }

    /// The person `value` names among the people of `project`.
    pub fn person(&self, project: ProjectId, value: &str) -> anyhow::Result<AccountId> {
        crate::people::find_person(
            self.view(),
            &crate::people::Me::new(self.account),
            Some(project),
            value,
        )
    }
}

/// Finds a project by ID, name or key. With no value it is the configured
/// default project, else the Inbox: by `account_inbox` once sync has one.
pub fn find_project(
    view: &View,
    value: Option<&str>,
    account_inbox: Option<ProjectId>,
) -> anyhow::Result<ProjectId> {
    let Some(value) = value else {
        let paths = tracker_store::StorePaths::discover()?;
        if let Some(default) = crate::config::DefaultProject::find(&paths)? {
            return find_project(view, Some(default.project()), account_inbox)
                .map_err(|_| crate::error::AppError::not_found(default.not_found()).into());
        }
        if let Some(inbox) = account_inbox {
            return if view.projects.contains_key(&inbox) {
                Ok(inbox)
            } else {
                Err(crate::error::AppError::not_found(
                    "the account's Inbox has not synced to this device yet; sync, then try again",
                )
                .into())
            };
        }
        return default_project(view).ok_or_else(|| {
            crate::error::AppError::not_found("inbox project was not found").into()
        });
    };
    if let Ok(id) = Uuid::parse_str(value) {
        let id = ProjectId::from(id);
        if view.projects.contains_key(&id) {
            return Ok(id);
        }
    }
    resolve_project(view, value)
}

fn resolve_project(view: &View, value: &str) -> anyhow::Result<ProjectId> {
    let mut matches: Vec<_> = view
        .projects
        .values()
        .filter(|project| project.name == value)
        .collect();
    if matches.is_empty() {
        let key = value.to_ascii_uppercase();
        matches = view
            .projects
            .values()
            .filter(|project| {
                project.key.as_ref() == Some(&key)
                    || view
                        .former_keys
                        .get(&project.id)
                        .is_some_and(|keys| keys.contains(&key))
            })
            .collect();
    }
    let Some(first) = matches.first() else {
        return Err(
            crate::error::AppError::not_found(format!("project {value:?} was not found")).into(),
        );
    };
    let mut active = matches.iter().filter(|project| !project.archived);
    let selected = match (active.next(), active.next()) {
        (Some(project), None) => Some(project),
        (Some(_), Some(_)) => None,
        (None, _) if matches.len() == 1 => Some(first),
        (None, _) => None,
    };
    let Some(selected) = selected else {
        return Err(crate::error::AppError::conflict(format!(
            "project {value:?} is ambiguous; use its full ID"
        ))
        .into());
    };
    Ok(selected.id)
}

pub fn now_ms() -> anyhow::Result<u64> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the Unix epoch")?;
    u64::try_from(duration.as_millis()).context("system time is out of range")
}

#[cfg(test)]
mod tests {
    use tracker_core::{AccountId, Project, ProjectId, RankingMode, View};

    use super::resolve_project;

    #[test]
    fn active_project_wins_over_archived_duplicate_name() {
        let active = ProjectId::from_bytes([1; 16]);
        let archived = ProjectId::from_bytes([2; 16]);
        let view = View {
            projects: [(active, false), (archived, true)]
                .into_iter()
                .map(|(id, archived)| {
                    (
                        id,
                        Project {
                            key: None,
                            id,
                            name: "contextus".to_owned(),
                            owner: AccountId::from_bytes([3; 16]),
                            ranking: RankingMode::Computed,
                            archived,
                        },
                    )
                })
                .collect(),
            ..View::default()
        };

        assert_eq!(
            resolve_project(&view, "contextus").expect("active name"),
            active
        );
    }
}
