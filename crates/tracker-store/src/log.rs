use tracker_core::Op;

use crate::{Error, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Local,
    Remote,
}

impl Origin {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }
}

impl Store {
    pub fn append_op(&self, op: &Op, origin: Origin, received_at: u64) -> Result<(), Error> {
        let wall_ms = to_i64(op.hlc.wall_ms(), "wall_ms")?;
        let received_at = to_i64(received_at, "received_at")?;
        self.connection().execute(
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
}

fn to_i64(value: u64, field: &'static str) -> Result<i64, Error> {
    i64::try_from(value).map_err(|_| Error::ValueOutOfRange(field))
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
    use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectId};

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
