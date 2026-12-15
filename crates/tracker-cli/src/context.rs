use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use tracker_core::{
    AccountId, ActorId, DeviceId, HlcClock, Op, OpMeta, ProjectId, TaskId, View, default_project,
    ensure_inbox,
};
use tracker_store::Store;
use uuid::Uuid;

pub(crate) struct Context {
    pub store: Store,
    account: AccountId,
    device: DeviceId,
    actor: ActorId,
    clock: HlcClock,
}

impl Context {
    pub fn open() -> anyhow::Result<Self> {
        let store = Store::open_default().context("open Tracker store")?;
        let (account, device) = match store.local_identity()? {
            Some(identity) => identity,
            None => {
                let account = AccountId::from(Uuid::new_v4());
                let device = DeviceId::from(Uuid::new_v4());
                store.register_identity(account, device)?;
                (account, device)
            }
        };
        let clock = store.last_hlc()?.map_or_else(
            || HlcClock::new(device),
            |last| HlcClock::resume(device, last),
        );
        let actor = ActorId::from(account.into_uuid());
        Ok(Self {
            store,
            account,
            device,
            actor,
            clock,
        })
    }

    pub fn owner(&self) -> AccountId {
        self.account
    }

    pub fn view(&self) -> anyhow::Result<View> {
        self.store.load_summary().context("load Tracker view")
    }

    pub fn next_meta(&mut self) -> anyhow::Result<OpMeta> {
        Ok(OpMeta {
            id: tracker_core::OpId::from(Uuid::now_v7()),
            device: self.device,
            actor: self.actor,
            hlc: self
                .clock
                .tick(now_ms()?)
                .context("advance logical clock")?,
        })
    }

    pub fn commit(&mut self, op: &Op) -> anyhow::Result<()> {
        self.store
            .commit_local(op, op.hlc.wall_ms())
            .context("commit Tracker operation")
    }

    pub fn ensure_inbox(&mut self) -> anyhow::Result<ProjectId> {
        if let Some(project) = default_project(&self.view()?) {
            return Ok(project);
        }
        let project = ProjectId::from(Uuid::new_v4());
        let meta = self.next_meta()?;
        let ops = ensure_inbox(&self.view()?, project, self.account, meta)?;
        for op in &ops {
            self.commit(op)?;
        }
        Ok(project)
    }

    pub fn project(&self, value: Option<&str>) -> anyhow::Result<ProjectId> {
        let Some(value) = value else {
            let paths = tracker_store::StorePaths::discover()?;
            if let Some(project) = crate::config::Config::load(&paths)?.default_project {
                return self.project(Some(&project));
            }
            return default_project(&self.view()?).ok_or_else(|| {
                crate::error::AppError::not_found("inbox project was not found").into()
            });
        };
        let view = self.view()?;
        if let Ok(id) = Uuid::parse_str(value) {
            let id = ProjectId::from(id);
            if view.projects.contains_key(&id) {
                return Ok(id);
            }
        }
        resolve_project(&view, value)
    }

    pub fn task(&self, value: &str) -> anyhow::Result<TaskId> {
        crate::ids::resolve_id(value, &self.view()?)
    }

    pub fn display_task(&self, task: TaskId) -> anyhow::Result<String> {
        Ok(crate::ids::display_id(task, &self.view()?))
    }
}

fn resolve_project(view: &View, value: &str) -> anyhow::Result<ProjectId> {
    let matches: Vec<_> = view
        .projects
        .values()
        .filter(|project| project.name == value)
        .collect();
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
            "project name {value:?} is ambiguous"
        ))
        .into());
    };
    Ok(selected.id)
}

pub(crate) fn now_ms() -> anyhow::Result<u64> {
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
