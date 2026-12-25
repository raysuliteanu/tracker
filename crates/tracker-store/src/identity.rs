//! This store's identity: the account and device it writes ops as, and
//! whether it has accepted ops stamped later than the local clock.

use rusqlite::Connection;
use tracker_core::{AccountId, DeviceId, Hlc};
use uuid::Uuid;

use crate::{Error, Store};

impl Store {
    pub fn local_identity(&self) -> Result<Option<(AccountId, DeviceId)>, Error> {
        local_identity_from(self.connection())
    }

    /// Every person ID this store has written ops as: its local account and
    /// each one it adopted since, which `adopt_account` keeps.
    pub fn accounts(&self) -> Result<std::collections::BTreeSet<AccountId>, Error> {
        accounts_from(self.connection())
    }
}

pub(crate) fn accounts_from(
    connection: &Connection,
) -> Result<std::collections::BTreeSet<AccountId>, Error> {
    let mut statement = connection.prepare("SELECT id FROM account")?;
    let ids = statement.query_map([], |row| row.get::<_, String>(0))?;
    ids.map(|id| Ok(AccountId::from(Uuid::parse_str(&id?)?)))
        .collect()
}

pub(crate) fn local_identity_from(
    connection: &Connection,
) -> Result<Option<(AccountId, DeviceId)>, Error> {
    let mut statement = connection.prepare("SELECT id, account FROM device LIMIT 1")?;
    let mut rows = statement.query([])?;
    if let Some(row) = rows.next()? {
        let device = DeviceId::from(Uuid::parse_str(&row.get::<_, String>(0)?)?);
        let account = AccountId::from(Uuid::parse_str(&row.get::<_, String>(1)?)?);
        Ok(Some((account, device)))
    } else {
        Ok(None)
    }
}

pub(crate) fn register_identity_to(
    connection: &Connection,
    account: AccountId,
    device: DeviceId,
) -> Result<(), Error> {
    connection.execute(
        "INSERT INTO account (id) VALUES (?1)",
        [account.to_string()],
    )?;
    connection.execute(
        "INSERT INTO device (id, account) VALUES (?1, ?2)",
        rusqlite::params![device.to_string(), account.to_string()],
    )?;
    Ok(())
}

/// The newest timestamp across every device, so the local clock absorbs remote ones.
/// Accepted ops that are still in the future are ignored, so that accepting
/// one bad clock's op does not move this device's clock too.
pub(crate) fn last_hlc_from(connection: &Connection) -> Result<Option<Hlc>, Error> {
    let mut statement = connection.prepare(
        "SELECT wall_ms, counter, device FROM ops
         WHERE wall_ms <= ?1 OR id NOT IN (SELECT op_id FROM accepted_future)
         ORDER BY wall_ms DESC, counter DESC, device DESC LIMIT 1",
    )?;
    let mut rows = statement.query([crate::log::to_i64(now_ms(), "wall_ms")?])?;
    if let Some(row) = rows.next()? {
        let wall_ms =
            u64::try_from(row.get::<_, i64>(0)?).map_err(|_| Error::ValueOutOfRange("wall_ms"))?;
        let device = DeviceId::from(Uuid::parse_str(&row.get::<_, String>(2)?)?);
        Ok(Some(Hlc::new(wall_ms, row.get(1)?, device)))
    } else {
        Ok(None)
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

impl Store {
    /// Whether an accepted op is still in the future. A local change can then
    /// lose to it, so callers check before appending.
    pub fn has_accepted_future(&self) -> Result<bool, Error> {
        has_accepted_future_from(self.connection())
    }
}

pub(crate) fn has_accepted_future_from(connection: &Connection) -> Result<bool, Error> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops JOIN accepted_future ON ops.id = accepted_future.op_id
                        WHERE ops.wall_ms > ?1)",
        [crate::log::to_i64(now_ms(), "wall_ms")?],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use tracker_core::{AccountId, DeviceId};

    use crate::Store;

    #[test]
    fn adopting_an_account_keeps_the_former_one() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store =
            Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
        assert_eq!(store.accounts().expect("accounts"), BTreeSet::new());
        let local = AccountId::from_bytes([1; 16]);
        let person = AccountId::from_bytes([2; 16]);
        let write = store.begin_write().expect("write");
        write
            .ensure_identity(local, DeviceId::from_bytes([3; 16]))
            .expect("identity");
        write.adopt_account(person).expect("adopt");
        write.commit().expect("commit");

        assert_eq!(
            store.local_identity().expect("identity").map(|(id, _)| id),
            Some(person)
        );
        assert_eq!(
            store.accounts().expect("accounts"),
            BTreeSet::from([local, person])
        );
    }

    const LOCAL: AccountId = AccountId::from_bytes([1; 16]);
    const PERSON: AccountId = AccountId::from_bytes([2; 16]);
    const OTHER: AccountId = AccountId::from_bytes([5; 16]);
    const DEVICE: DeviceId = DeviceId::from_bytes([3; 16]);

    /// A store whose own ops make a project, two tasks, a label, an
    /// assignment to itself and a dependency, plus one op whose actor is
    /// somebody else, as a log import can bring.
    fn store_with_own_ops(path: &std::path::Path) -> Store {
        use tracker_core::{
            ActorId, AddTask, Hlc, OpId, OpMeta, ProjectId, TaskId, TaskPatch, add_dependency,
            add_project, add_task, set_task_fields,
        };

        let mut store = Store::open(path.join("tracker.sqlite3")).expect("store should open");
        let project = ProjectId::from_bytes([4; 16]);
        let (first, second) = (TaskId::from_bytes([6; 16]), TaskId::from_bytes([7; 16]));
        let meta = |n: u8, actor: AccountId| OpMeta {
            id: OpId::from_bytes([n; 16]),
            device: DEVICE,
            actor: ActorId::from_bytes(*actor.as_bytes()),
            hlc: Hlc::new(100 + u64::from(n), 0, DEVICE),
        };
        let task = |task: TaskId, labels: &[&str], assignee: Option<AccountId>| AddTask {
            project,
            task,
            title: format!("task {task}"),
            notes: None,
            due: None,
            priority: None,
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            assignee,
            created: 1,
            recurrence: None,
        };
        let mut write = store.begin_write().expect("write");
        write.ensure_identity(LOCAL, DEVICE).expect("identity");
        let op = add_project(
            write.view(),
            project,
            "Work".to_owned(),
            LOCAL,
            meta(10, LOCAL),
        );
        write.append(&op.expect("op"), 200).expect("append");
        let op = add_task(
            write.view(),
            task(first, &["home"], Some(LOCAL)),
            meta(11, LOCAL),
        );
        write.append(&op.expect("op"), 200).expect("append");
        let op = add_task(write.view(), task(second, &[], None), meta(12, LOCAL));
        write.append(&op.expect("op"), 200).expect("append");
        let op = add_dependency(write.view(), second, first, meta(13, LOCAL));
        write.append(&op.expect("op"), 200).expect("append");
        let patch = TaskPatch {
            title: Some("imported".to_owned()),
            ..TaskPatch::default()
        };
        let op = set_task_fields(write.view(), second, patch, meta(14, OTHER));
        write.append(&op.expect("op"), 200).expect("append");
        write.commit().expect("commit");
        store
    }

    #[test]
    fn adopting_an_account_restamps_the_former_id_as_actor_and_nothing_else() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store = store_with_own_ops(temp.path());
        let before = store.all_stored_ops().expect("ops");
        let summary = store.load_summary().expect("view");

        join(&mut store).expect("join");

        let after = store.all_stored_ops().expect("ops");
        assert_eq!(after.len(), before.len());
        for (before, after) in before.iter().zip(&after) {
            let expected = if before.op.actor.as_bytes() == LOCAL.as_bytes() {
                tracker_core::ActorId::from_bytes(*PERSON.as_bytes())
            } else {
                before.op.actor
            };
            let mut restamped = before.clone();
            restamped.op.actor = expected;
            assert_eq!(after, &restamped, "only the actor changes");
        }
        assert_eq!(
            after
                .iter()
                .filter(|stored| stored.op.actor.as_bytes() == OTHER.as_bytes())
                .count(),
            1,
            "another person's op is left alone"
        );
        assert_eq!(
            store.load_view().expect("view"),
            tracker_core::fold(&store.all_ops().expect("ops")).expect("fold"),
            "the view agrees with the log"
        );
        let after_summary = store.load_summary().expect("view");
        assert_eq!(after_summary.projects, summary.projects);
        assert_eq!(after_summary.tasks, summary.tasks);
    }

    /// Restamps and adopts in one transaction, as a joining store does.
    fn join(store: &mut Store) -> Result<(), crate::Error> {
        let mut write = store.begin_write()?;
        write.restamp_actor(PERSON)?;
        write.adopt_account(PERSON)?;
        write.commit()
    }

    #[test]
    fn adopting_an_account_again_restamps_nothing() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store = store_with_own_ops(temp.path());
        join(&mut store).expect("join");
        let once = store.all_stored_ops().expect("ops");

        join(&mut store).expect("join again");

        assert_eq!(store.all_stored_ops().expect("ops"), once);
    }

    #[test]
    fn adopting_an_account_refuses_to_restamp_an_op_that_may_have_been_sent() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store = store_with_own_ops(temp.path());
        let sealed = store.all_ops().expect("ops")[0].id;
        store
            .set_outbox_envelope(sealed, "{}")
            .expect("seal the op");
        let before = store.all_stored_ops().expect("ops");

        let error = join(&mut store).expect_err("refused");

        assert!(
            matches!(error, crate::Error::ActorAlreadySent(op) if op == sealed),
            "{error}"
        );
        assert_eq!(store.all_stored_ops().expect("ops"), before);
        assert_eq!(
            store.local_identity().expect("identity").map(|(id, _)| id),
            Some(LOCAL)
        );
    }
}
