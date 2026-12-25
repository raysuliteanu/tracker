//! The write path every front end shares: a `Context` over the store, whose
//! `write` runs one command's checks and ops in a single transaction under
//! the local identity and clock, names new tasks, and calls the after-write
//! hook the binary registers to wake the sync daemon. Also resolves project
//! and task names as people type them.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use tracker_core::{
    AccountId, ActorId, DeviceId, HlcClock, Op, OpBody, OpKind, OpMeta, ProjectId, TaskId, View,
    assign_missing_names, decode_op, default_project, ensure_inbox, would_lose,
};
use tracker_store::{SharedRole, Store, WriteTransaction};
use uuid::Uuid;

use crate::ids::Aliases;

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
        self.write_as(AccountId::from(Uuid::new_v4()), change)
    }

    /// Like `write_without_naming`; a store with no person yet gets `person`.
    pub(crate) fn write_as<T>(
        &mut self,
        person: AccountId,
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
            .ensure_identity(person, DeviceId::from(Uuid::new_v4()))
            .context("load local identity")?;
        let clock = transaction.last_hlc()?.map_or_else(
            || HlcClock::new(device),
            |last| HlcClock::resume(device, last),
        );
        let shared = transaction
            .shared_projects()
            .context("load shared projects")?
            .into_iter()
            .map(|shared| (shared.project, shared.role))
            .collect();
        let mut writer = Writer {
            transaction,
            account,
            device,
            clock,
            shared,
        };
        let result = change(&mut writer).map_err(|error| match writer.aliases() {
            Ok(aliases) => crate::error::with_names(error, writer.view(), &aliases),
            Err(_) => error,
        })?;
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

    /// The store's local project aliases.
    pub fn aliases(&self) -> anyhow::Result<Aliases> {
        self.store
            .project_aliases()
            .context("load local project aliases")
    }

    pub fn project(&self, value: Option<&str>) -> anyhow::Result<ProjectId> {
        find_project(
            &self.view()?,
            value,
            self.store.account_inbox()?,
            &self.aliases()?,
        )
    }

    pub fn task(&self, value: &str) -> anyhow::Result<TaskId> {
        crate::ids::resolve_id(value, &self.view()?, &self.aliases()?)
    }

    pub fn display_task(&self, task: TaskId) -> anyhow::Result<String> {
        Ok(crate::ids::DisplayIds::new(&self.view()?, &self.aliases()?).get(task))
    }
}

pub struct Writer<'a> {
    transaction: WriteTransaction<'a>,
    account: AccountId,
    device: DeviceId,
    clock: HlcClock,
    /// How this account holds each shared project, from the keyring.
    shared: BTreeMap<ProjectId, SharedRole>,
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
        self.refuse_unless_permitted(op)?;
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
            // A key for someone else's project is theirs to choose.
            if op.kind == OpKind::ProjectSet && self.is_joined(op.project) {
                continue;
            }
            self.append(&op)?;
        }
        Ok(())
    }

    /// Whether `project` is shared with this account by someone else.
    pub fn is_joined(&self, project: ProjectId) -> bool {
        matches!(self.shared.get(&project), Some(SharedRole::Joined { .. }))
    }

    /// Refuses a change only the owner of `project` may make, if it is
    /// shared with this account: every other device would reject its op
    /// (encryption specification, Authorship rule 4). `change` completes
    /// "only its owner can", such as "rename it".
    pub fn refuse_unless_owner(&self, project: ProjectId, change: &str) -> anyhow::Result<()> {
        if !self.is_joined(project) {
            return Ok(());
        }
        Err(crate::error::AppError::conflict(not_owner(
            self.view(),
            &crate::people::Me::new(self.account),
            &crate::people::ShareCodes::from_roster(&self.transaction.shared_people()?),
            project,
            &format!("only its owner can {change}"),
        ))
        .into())
    }

    /// Authorship rules 3 and 4 at write time: in a shared project, every
    /// op is the account's own, a member writes no project or invitation
    /// op, and a display name is set only by its own person. A refused op
    /// would apply here and nowhere else.
    fn refuse_unless_permitted(&self, op: &Op) -> anyhow::Result<()> {
        let Some(role) = self.shared.get(&op.project) else {
            return Ok(());
        };
        let joined = matches!(role, SharedRole::Joined { .. });
        let refusal = match decode_op(op) {
            _ if joined && op.actor.into_uuid() != self.account.into_uuid() => {
                Some("each person writes only in their own name".to_owned())
            }
            Some(OpBody::ProjectCreate(_) | OpBody::ProjectSet(_)) if joined => {
                Some("only its owner can change the project".to_owned())
            }
            Some(OpBody::MemberInvite(_)) if joined => Some("only its owner can invite".to_owned()),
            Some(OpBody::MemberRemove(_)) if joined => {
                Some("only its owner can remove a member".to_owned())
            }
            Some(OpBody::MemberSet(member)) if member.person != self.account => {
                Some("each person sets only their own display name".to_owned())
            }
            _ => None,
        };
        match refusal {
            Some(refusal) => Err(crate::error::AppError::conflict(if joined {
                not_owner(
                    self.view(),
                    &crate::people::Me::new(self.account),
                    &crate::people::ShareCodes::from_roster(&self.transaction.shared_people()?),
                    op.project,
                    &refusal,
                )
            } else {
                format!("{}: {refusal}", project_name(self.view(), op.project))
            })
            .into()),
            None => Ok(()),
        }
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
        find_project(
            self.view(),
            value,
            self.transaction.account_inbox()?,
            &self.aliases()?,
        )
    }

    /// The store's local project aliases.
    pub fn aliases(&self) -> anyhow::Result<Aliases> {
        self.transaction
            .project_aliases()
            .context("load local project aliases")
    }

    /// The account's Inbox, while sync is enabled.
    pub fn account_inbox(&self) -> anyhow::Result<Option<ProjectId>> {
        Ok(self.transaction.account_inbox()?)
    }

    pub fn task(&self, value: &str) -> anyhow::Result<TaskId> {
        crate::ids::resolve_id(value, self.view(), &self.aliases()?)
    }

    /// The person `value` names among the people of `project`, to assign a
    /// task to. A person the owner removed from the project is refused, as
    /// a person not in it is.
    pub fn person(&self, project: ProjectId, value: &str) -> anyhow::Result<AccountId> {
        let me = crate::people::Me::new(self.account);
        let codes = crate::people::ShareCodes::from_roster(&self.transaction.shared_people()?);
        let person = crate::people::find_person(self.view(), &me, &codes, Some(project), value)?;
        if self
            .view()
            .people
            .get(&(project, person))
            .is_some_and(|said| said.removed)
        {
            return Err(crate::error::AppError::conflict(format!(
                "{} was removed from {}, so no task there can be assigned to them",
                crate::people::person_name(self.view(), &me, &codes, project, person),
                project_name(self.view(), project)
            ))
            .into());
        }
        Ok(person)
    }
}

/// "Work is shared with you by Ray; <refusal>".
pub(crate) fn not_owner(
    view: &View,
    me: &crate::people::Me,
    codes: &crate::people::ShareCodes,
    project: ProjectId,
    refusal: &str,
) -> String {
    let owner = view.projects.get(&project).map_or_else(
        || "its owner".to_owned(),
        |found| crate::people::person_name(view, me, codes, project, found.owner),
    );
    format!(
        "{} is shared with you by {owner}; {refusal}",
        project_name(view, project)
    )
}

fn project_name(view: &View, project: ProjectId) -> String {
    view.projects
        .get(&project)
        .map_or_else(|| project.to_string(), |found| found.name.clone())
}

/// Finds a project by ID, name, key or local alias. With no value it is the
/// configured default project, else the Inbox: by `account_inbox` once sync
/// has one.
pub fn find_project(
    view: &View,
    value: Option<&str>,
    account_inbox: Option<ProjectId>,
    aliases: &Aliases,
) -> anyhow::Result<ProjectId> {
    let Some(value) = value else {
        let paths = tracker_store::StorePaths::discover()?;
        if let Some(default) = crate::config::DefaultProject::find(&paths)? {
            return find_project(view, Some(default.project()), account_inbox, aliases)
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
    resolve_project(view, value, aliases)
}

/// A project's keys are found as its tasks' names are (`TaskNames`): an
/// aliased project by its alias, and by its owner's keys only where no key
/// shown here matches. Then a name finds the projects it is the same as,
/// without regard to case or spelling (ADR 0018).
fn resolve_project(view: &View, value: &str, aliases: &Aliases) -> anyhow::Result<ProjectId> {
    let value = tracker_core::normalize_text(value);
    let key = value.to_ascii_uppercase();
    let has_key = |project: &&tracker_core::Project| {
        project.key.as_ref() == Some(&key)
            || view
                .former_keys
                .get(&project.id)
                .is_some_and(|keys| keys.contains(&key))
    };
    let mut matches: Vec<_> = view
        .projects
        .values()
        .filter(|project| match aliases.get(&project.id) {
            Some(alias) => *alias == key,
            None => has_key(project),
        })
        .collect();
    if matches.is_empty() {
        matches = view
            .projects
            .values()
            .filter(|project| aliases.contains_key(&project.id) && has_key(project))
            .collect();
    }
    if matches.is_empty() {
        let name = tracker_core::fold_name(&value);
        matches = view
            .projects
            .values()
            .filter(|project| tracker_core::fold_name(&project.name) == name)
            .collect();
    }
    if matches.is_empty() {
        return Err(
            crate::error::AppError::not_found(format!("project {value:?} was not found")).into(),
        );
    }
    let active: Vec<_> = matches
        .iter()
        .filter(|project| !project.archived)
        .copied()
        .collect();
    // An open project wins over archived ones that answer to the same value.
    let candidates = if active.is_empty() { matches } else { active };
    let [selected] = candidates.as_slice() else {
        let keys: Vec<_> = candidates
            .iter()
            .map(|project| {
                crate::ids::shown_key(project, aliases)
                    .map_or_else(|| project.id.to_string(), str::to_owned)
            })
            .collect();
        return Err(crate::error::AppError::conflict(format!(
            "project {value:?} is ambiguous: it could be {}; name it by its key",
            keys.join(", ")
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
    use std::collections::BTreeMap;

    use tracker_core::{AccountId, Project, ProjectId, RankingMode, View};

    use super::resolve_project;

    fn project(id: ProjectId, name: &str, key: &str) -> (ProjectId, Project) {
        (
            id,
            Project {
                key: Some(key.to_owned()),
                id,
                name: name.to_owned(),
                owner: AccountId::from_bytes([3; 16]),
                ranking: RankingMode::Computed,
                archived: false,
            },
        )
    }

    #[test]
    fn an_alias_names_a_shared_project_and_its_owners_key_falls_back() {
        let mine = ProjectId::from_bytes([1; 16]);
        let shared = ProjectId::from_bytes([2; 16]);
        let other = ProjectId::from_bytes([4; 16]);
        let view = View {
            projects: [
                project(mine, "Yard", "YT"),
                project(shared, "YouTube channel", "YT"),
                project(other, "Garden", "GD"),
            ]
            .into_iter()
            .collect(),
            ..View::default()
        };
        let aliases = BTreeMap::from([(shared, "YC".to_owned()), (other, "GD2".to_owned())]);

        let resolve = |value| resolve_project(&view, value, &aliases).ok();
        assert_eq!(resolve("yc"), Some(shared));
        assert_eq!(resolve("YT"), Some(mine), "the key shown here wins");
        assert_eq!(resolve("GD"), Some(other), "the owner's key, unambiguous");
        assert_eq!(resolve("GD2"), Some(other));

        let two = BTreeMap::from([(shared, "YC".to_owned()), (mine, "YD".to_owned())]);
        let error = resolve_project(&view, "YT", &two).expect_err("two owners' keys");
        assert_eq!(crate::error::AppError::exit_code(&error), 4);
    }

    #[test]
    fn a_name_finds_its_project_without_regard_to_case_or_spelling() {
        let cafe = ProjectId::from_bytes([1; 16]);
        let tokyo = ProjectId::from_bytes([2; 16]);
        let view = View {
            projects: [
                project(cafe, "Caf\u{e9}", "CA"),
                project(tokyo, "東京", "PRJ"),
            ]
            .into_iter()
            .collect(),
            ..View::default()
        };
        let resolve = |value| resolve_project(&view, value, &BTreeMap::new()).ok();
        assert_eq!(resolve("caf\u{e9}"), Some(cafe));
        assert_eq!(resolve("CAFE\u{301}"), Some(cafe));
        assert_eq!(resolve(" Café "), Some(cafe));
        assert_eq!(resolve("東京"), Some(tokyo));
        assert_eq!(resolve("prj"), Some(tokyo));
    }

    #[test]
    fn a_key_is_tried_before_a_name() {
        let tracker = ProjectId::from_bytes([1; 16]);
        let named_like_a_key = ProjectId::from_bytes([2; 16]);
        let view = View {
            projects: [
                project(tracker, "tracker", "TRK"),
                project(named_like_a_key, "trk", "TR"),
            ]
            .into_iter()
            .collect(),
            ..View::default()
        };
        let resolve = |value| resolve_project(&view, value, &BTreeMap::new()).ok();
        assert_eq!(resolve("TRK"), Some(tracker));
        assert_eq!(resolve("trk"), Some(tracker));
        assert_eq!(resolve("tracker"), Some(tracker));
    }

    #[test]
    fn a_name_two_projects_share_is_ambiguous_and_names_their_keys() {
        let first = ProjectId::from_bytes([1; 16]);
        let second = ProjectId::from_bytes([2; 16]);
        let view = View {
            projects: [project(first, "Dup", "DU"), project(second, "dup", "DU2")]
                .into_iter()
                .collect(),
            ..View::default()
        };
        let error = resolve_project(&view, "DUP", &BTreeMap::new()).expect_err("ambiguous");
        assert_eq!(crate::error::AppError::exit_code(&error), 4);
        let message = error.to_string();
        assert!(
            message.contains("DU, DU2"),
            "the error should list the keys: {message}"
        );
        assert!(!message.contains(&first.to_string()), "{message}");
        assert!(!message.contains("full ID"), "{message}");
    }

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
            resolve_project(&view, "contextus", &BTreeMap::new()).expect("active name"),
            active
        );
    }
}
