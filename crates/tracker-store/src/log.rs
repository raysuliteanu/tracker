use rusqlite::Connection;
use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectId};
use uuid::Uuid;

use crate::{Error, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Local,
    Remote,
}

impl Origin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "local" => Ok(Self::Local),
            "remote" => Ok(Self::Remote),
            _ => Err(Error::InvalidViewValue("origin")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOp {
    pub op: Op,
    pub received_at: u64,
    pub origin: Origin,
}

impl Store {
    pub fn all_ops(&self) -> Result<Vec<Op>, Error> {
        all_ops_from(self.connection())
    }

    pub fn all_stored_ops(&self) -> Result<Vec<StoredOp>, Error> {
        all_stored_ops_from(self.connection())
    }

    pub fn import_log(&mut self, ops: &[StoredOp]) -> Result<(), Error> {
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for stored in ops {
            append_op_to(&transaction, &stored.op, stored.origin, stored.received_at)?;
        }
        crate::view::apply_op_to(&transaction)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn append_op(&self, op: &Op, origin: Origin, received_at: u64) -> Result<(), Error> {
        append_op_to(self.connection(), op, origin, received_at)
    }

    pub fn commit_local(&mut self, op: &Op, received_at: u64) -> Result<(), Error> {
        self.commit_inner(op, received_at, None)
    }

    fn commit_inner(
        &mut self,
        op: &Op,
        received_at: u64,
        fail_after: Option<usize>,
    ) -> Result<(), Error> {
        let transaction = self
            .connection_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        append_op_to(&transaction, op, Origin::Local, received_at)?;
        if fail_after == Some(1) {
            return Err(std::io::Error::other("injected failure after op append").into());
        }
        crate::view::apply_op_to(&transaction)?;
        if fail_after == Some(2) {
            return Err(std::io::Error::other("injected failure after view update").into());
        }
        transaction.execute(
            "INSERT INTO outbox (op_id, created_at) VALUES (?1, ?2)",
            rusqlite::params![op.id.to_string(), to_i64(received_at, "received_at")?],
        )?;
        if fail_after == Some(3) {
            return Err(std::io::Error::other("injected failure after outbox append").into());
        }
        transaction.commit()?;
        Ok(())
    }
}

pub(crate) fn append_op_to(
    connection: &Connection,
    op: &Op,
    origin: Origin,
    received_at: u64,
) -> Result<(), Error> {
    let wall_ms = to_i64(op.hlc.wall_ms(), "wall_ms")?;
    let received_at = to_i64(received_at, "received_at")?;
    connection.execute(
        "INSERT INTO ops (
            id, device, actor, wall_ms, counter, project, kind, kind_ver, body,
            received_at, origin
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        rusqlite::params![
            op.id.to_string(),
            op.device.to_string(),
            op.actor.to_string(),
            wall_ms,
            op.hlc.counter(),
            op.project.to_string(),
            op.kind.as_str(),
            op.kind_ver,
            &op.body,
            received_at,
            origin.as_str(),
        ],
    )?;
    Ok(())
}

pub(crate) fn to_i64(value: u64, field: &'static str) -> Result<i64, Error> {
    i64::try_from(value).map_err(|_| Error::ValueOutOfRange(field))
}

pub(crate) fn all_ops_from(connection: &Connection) -> Result<Vec<Op>, Error> {
    Ok(all_stored_ops_from(connection)?
        .into_iter()
        .map(|stored| stored.op)
        .collect())
}

pub(crate) fn all_stored_ops_from(connection: &Connection) -> Result<Vec<StoredOp>, Error> {
    let mut statement = connection.prepare(
        "SELECT id, device, actor, wall_ms, counter, project, kind, kind_ver, body,
                received_at, origin
         FROM ops ORDER BY wall_ms, counter, device, id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, u32>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, u16>(7)?,
            row.get::<_, Vec<u8>>(8)?,
            row.get::<_, i64>(9)?,
            row.get::<_, String>(10)?,
        ))
    })?;

    rows.map(|row| {
        let (
            id,
            device,
            actor,
            wall_ms,
            counter,
            project,
            kind,
            kind_ver,
            body,
            received_at,
            origin,
        ) = row?;
        let wall_ms = u64::try_from(wall_ms).map_err(|_| Error::ValueOutOfRange("wall_ms"))?;
        let received_at =
            u64::try_from(received_at).map_err(|_| Error::ValueOutOfRange("received_at"))?;
        let device = DeviceId::from(Uuid::parse_str(&device)?);
        Ok(StoredOp {
            op: Op {
                id: OpId::from(Uuid::parse_str(&id)?),
                device,
                actor: ActorId::from(Uuid::parse_str(&actor)?),
                hlc: Hlc::new(wall_ms, counter, device),
                project: ProjectId::from(Uuid::parse_str(&project)?),
                kind: OpKind::from(kind),
                kind_ver,
                body,
            },
            received_at,
            origin: Origin::parse(&origin)?,
        })
    })
    .collect()
}

pub(super) const LOG_SCHEMA: &str = r#"
CREATE TABLE ops (
    id TEXT PRIMARY KEY,
    device TEXT NOT NULL,
    actor TEXT NOT NULL,
    wall_ms INTEGER NOT NULL,
    counter INTEGER NOT NULL,
    project TEXT NOT NULL,
    kind TEXT NOT NULL,
    kind_ver INTEGER NOT NULL,
    body BLOB NOT NULL,
    received_at INTEGER NOT NULL,
    origin TEXT NOT NULL CHECK (origin IN ('local', 'remote'))
);
CREATE INDEX ops_order ON ops (wall_ms, counter, device, id);

CREATE TABLE device (
    id TEXT PRIMARY KEY,
    account TEXT NOT NULL
);

CREATE TABLE account (
    id TEXT PRIMARY KEY
);

CREATE TABLE sync_state (
    stream TEXT PRIMARY KEY,
    cursor INTEGER NOT NULL DEFAULT 0,
    last_success INTEGER,
    last_error TEXT
);

CREATE TABLE outbox (
    op_id TEXT PRIMARY KEY REFERENCES ops(id),
    created_at INTEGER NOT NULL
);

CREATE TRIGGER ops_no_update
BEFORE UPDATE ON ops
BEGIN
    SELECT RAISE(ABORT, 'ops are append-only');
END;

CREATE TRIGGER ops_no_delete
BEFORE DELETE ON ops
BEGIN
    SELECT RAISE(ABORT, 'ops are append-only');
END;
"#;

#[cfg(test)]
mod tests {
    use tracker_core::{
        AccountId, ActorId, DeviceId, Hlc, Op, OpId, OpKind, OpMeta, ProjectId, View, add_project,
    };

    use crate::{Origin, Store};

    fn op() -> Op {
        let device = DeviceId::from_bytes([1; 16]);
        Op {
            id: OpId::from_bytes([2; 16]),
            device,
            actor: ActorId::from_bytes([3; 16]),
            hlc: Hlc::new(100, 0, device),
            project: ProjectId::from_bytes([4; 16]),
            kind: OpKind::TaskSet,
            kind_ver: 1,
            body: vec![1, 2, 3],
        }
    }

    #[test]
    fn local_transaction_rolls_back_after_each_injected_failure() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store =
            Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
        let device = DeviceId::from_bytes([4; 16]);
        let op = add_project(
            &View::default(),
            ProjectId::from_bytes([4; 16]),
            "Inbox".to_owned(),
            AccountId::from_bytes([3; 16]),
            OpMeta {
                id: OpId::from_bytes([2; 16]),
                device,
                actor: ActorId::from_bytes([3; 16]),
                hlc: Hlc::new(100, 0, device),
            },
        )
        .expect("project command should be valid");

        for step in 1..=3 {
            assert!(store.commit_inner(&op, 100, Some(step)).is_err());
            for table in ["ops", "projects", "outbox"] {
                let count: i64 = store
                    .connection()
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })
                    .expect("table should be queryable");
                assert_eq!(count, 0, "{table} changed after failure at step {step}");
            }
        }

        store.commit_local(&op, 100).expect("commit should succeed");
        for table in ["ops", "projects", "outbox"] {
            let count: i64 = store
                .connection()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("table should be queryable");
            assert_eq!(count, 1, "{table} was not committed");
        }
    }

    #[test]
    fn two_connections_can_interleave_writes_without_busy_errors() {
        let temp = tempfile::tempdir().expect("temp directory");
        let path = temp.keep().join("tracker.sqlite3");
        let mut first = Store::open(&path).expect("first store should open");
        let mut second = Store::open(&path).expect("second store should open");
        let make_ops = |start: u8| {
            (start..start + 10)
                .map(|id| {
                    let device = DeviceId::from_bytes([start; 16]);
                    Op {
                        id: OpId::from_bytes([id; 16]),
                        device,
                        actor: ActorId::from_bytes([3; 16]),
                        hlc: Hlc::new(u64::from(id), 0, device),
                        project: ProjectId::from_bytes([id; 16]),
                        kind: OpKind::Unknown("test.only".to_owned()),
                        kind_ver: 1,
                        body: Vec::new(),
                    }
                })
                .collect::<Vec<_>>()
        };
        let first_ops = make_ops(10);
        let second_ops = make_ops(20);
        let barrier = std::sync::Barrier::new(3);

        std::thread::scope(|scope| {
            for (store, ops) in [(&mut first, first_ops), (&mut second, second_ops)] {
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    for op in ops {
                        store
                            .commit_local(&op, 100)
                            .expect("concurrent commit should succeed");
                    }
                });
            }
            barrier.wait();
        });

        let count: i64 = first
            .connection()
            .query_row("SELECT COUNT(*) FROM ops", [], |row| row.get(0))
            .expect("ops should be queryable");
        assert_eq!(count, 20);
    }

    #[test]
    fn ops_are_append_only() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
        store
            .append_op(&op(), Origin::Local, 100)
            .expect("op should append");

        let update = store
            .connection()
            .execute("UPDATE ops SET kind = 'changed'", []);
        let delete = store.connection().execute("DELETE FROM ops", []);
        assert!(update.is_err());
        assert!(delete.is_err());
        let count: i64 = store
            .connection()
            .query_row("SELECT COUNT(*) FROM ops", [], |row| row.get(0))
            .expect("op should still exist");
        assert_eq!(count, 1);
    }
}
