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
        let clock = store
            .last_hlc(device)?
            .map_or_else(|| HlcClock::new(device), HlcClock::resume);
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
        let mut matches = view
            .projects
            .values()
            .filter(|project| project.name == value)
            .map(|project| project.id);
        let first = matches.next();
        let Some(first) = first else {
            return Err(crate::error::AppError::not_found(format!(
                "project {value:?} was not found"
            ))
            .into());
        };
        if matches.next().is_some() {
            return Err(crate::error::AppError::conflict(format!(
                "project name {value:?} is ambiguous"
            ))
            .into());
        }
        Ok(first)
    }

    pub fn task(&self, value: &str) -> anyhow::Result<TaskId> {
        crate::ids::resolve_id(value, &self.view()?)
    }

    pub fn display_task(&self, task: TaskId) -> anyhow::Result<String> {
        Ok(crate::ids::display_id(task, &self.view()?))
    }
}

fn now_ms() -> anyhow::Result<u64> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the Unix epoch")?;
    u64::try_from(duration.as_millis()).context("system time is out of range")
}
