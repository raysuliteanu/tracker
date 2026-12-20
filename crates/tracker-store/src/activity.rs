//! The activity log (§5.4): a readable history of what each op changed on a
//! project or task, derived from the log.

use std::collections::BTreeMap;

use tracker_core::{FieldValue, Op, OpId, ProjectField, ProjectId, TaskField};

use crate::{Error, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityEntity {
    Project(ProjectId),
    Task(tracker_core::TaskId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityChange {
    pub entity: ActivityEntity,
    pub field: String,
    pub value: FieldValue,
    pub superseded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityRecord {
    pub op: Op,
    pub changes: Vec<ActivityChange>,
}

impl Store {
    pub fn activity(&self, project: ProjectId) -> Result<Vec<ActivityRecord>, Error> {
        let mut records: Vec<ActivityRecord> = self
            .all_ops()?
            .into_iter()
            .filter(|op| op.project == project)
            .map(|op| ActivityRecord {
                op,
                changes: Vec::new(),
            })
            .collect();
        let indices: BTreeMap<OpId, usize> = records
            .iter()
            .enumerate()
            .map(|(index, record)| (record.op.id, index))
            .collect();

        let mut statement = self.connection().prepare(
            "SELECT entity_kind, entity_id, field, meta_json FROM field_meta
             ORDER BY entity_kind, entity_id, field",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (kind, id, field, meta) = row?;
            let meta: tracker_core::FieldMeta = serde_json::from_str(&meta)?;
            let (entity, field) = match kind.as_str() {
                "project" => (
                    ActivityEntity::Project(ProjectId::from(uuid::Uuid::parse_str(&id)?)),
                    field_name::<ProjectField>(&field)?,
                ),
                "task" => (
                    ActivityEntity::Task(tracker_core::TaskId::from(uuid::Uuid::parse_str(&id)?)),
                    field_name::<TaskField>(&field)?,
                ),
                _ => return Err(Error::InvalidViewValue("entity_kind")),
            };
            add_change(
                &mut records,
                &indices,
                meta.winner.stamp.op,
                ActivityChange {
                    entity: entity.clone(),
                    field: field.clone(),
                    value: meta.winner.value,
                    superseded: false,
                },
            );
            for version in meta.superseded {
                add_change(
                    &mut records,
                    &indices,
                    version.stamp.op,
                    ActivityChange {
                        entity: entity.clone(),
                        field: field.clone(),
                        value: version.value,
                        superseded: true,
                    },
                );
            }
        }
        Ok(records)
    }
}

fn add_change(
    records: &mut [ActivityRecord],
    indices: &BTreeMap<OpId, usize>,
    op: OpId,
    change: ActivityChange,
) {
    if let Some(index) = indices.get(&op) {
        records[*index].changes.push(change);
    }
}

fn field_name<T: serde::Serialize + serde::de::DeserializeOwned>(
    field: &str,
) -> Result<String, Error> {
    let value: T = serde_json::from_str(field)?;
    let encoded = serde_json::to_string(&value)?;
    Ok(encoded.trim_matches('"').to_owned())
}

#[cfg(test)]
mod tests {
    use tracker_core::{
        AccountId, ActorId, DeviceId, FieldValue, Hlc, OpId, OpKind, OpMeta, ProjectCreate,
        ProjectId, TaskCreate, TaskId, TaskSet, TaskStatus, encode_body,
    };

    use crate::Store;

    #[test]
    fn activity_shows_superseded_values_and_their_actors() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store =
            Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
        let project = ProjectId::from_bytes([1; 16]);
        let task = TaskId::from_bytes([2; 16]);
        let device = DeviceId::from_bytes([3; 16]);
        fn make_op<T: serde::Serialize>(
            id: u8,
            actor: ActorId,
            kind: OpKind,
            body: T,
            project: ProjectId,
            device: DeviceId,
        ) -> tracker_core::Op {
            let body = encode_body(&body).expect("body should encode");
            let meta = OpMeta {
                id: OpId::from_bytes([id; 16]),
                device,
                actor,
                hlc: Hlc::new(u64::from(id), 0, device),
            };
            tracker_core::Op {
                id: meta.id,
                device: meta.device,
                actor: meta.actor,
                hlc: meta.hlc,
                project,
                kind,
                kind_ver: 1,
                body,
            }
        }
        let first_actor = ActorId::from_bytes([4; 16]);
        let second_actor = ActorId::from_bytes([5; 16]);
        let create_project = make_op(
            1,
            first_actor,
            OpKind::ProjectCreate,
            ProjectCreate {
                key: None,
                name: "Inbox".to_owned(),
                owner: AccountId::from_bytes([4; 16]),
            },
            project,
            device,
        );
        let create_task = make_op(
            2,
            first_actor,
            OpKind::TaskCreate,
            TaskCreate {
                number: None,
                task,
                title: "Old title".to_owned(),
                notes: None,
                status: TaskStatus::Pending,
                due: None,
                priority: None,
                labels: Default::default(),
                assignee: None,
                created: 2,
                started: None,
                completed: None,
                explicit_position: None,
                recurrence: None,
            },
            project,
            device,
        );
        let mut set = TaskSet::new(task);
        set.title = Some("New title".to_owned());
        let set_title = make_op(3, second_actor, OpKind::TaskSet, set, project, device);
        for op in [create_project, create_task, set_title] {
            store.commit_local(&op, 100).expect("commit should succeed");
        }

        let activity = store.activity(project).expect("activity should load");
        let old = activity
            .iter()
            .find(|record| record.op.actor == first_actor && record.op.kind == OpKind::TaskCreate)
            .and_then(|record| record.changes.iter().find(|change| change.field == "title"))
            .expect("old title should be present");
        assert!(old.superseded);
        assert_eq!(old.value, FieldValue::Text("Old title".to_owned()));
        let new = activity
            .iter()
            .find(|record| record.op.actor == second_actor)
            .and_then(|record| record.changes.iter().find(|change| change.field == "title"))
            .expect("new title should be present");
        assert!(!new.superseded);
        assert_eq!(new.value, FieldValue::Text("New title".to_owned()));
    }
}
