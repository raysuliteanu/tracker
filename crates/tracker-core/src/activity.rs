//! What an op says, decoded for the activity log (architecture §5.4): the body
//! of each kind and version the fold reads, read the same way the fold reads it.

use crate::fold::{decode_body, decode_task_set};
use crate::payload::ObservedRemove;
use crate::{
    Dependency, LabelChange, MemberInvite, MemberRemove, MemberSet, Op, OpKind, ProjectCreate,
    ProjectSet, TaskCreate, TaskLabel, TaskSet,
};

/// An op's body. A `task.set` from before version 3 is read as version 3, and
/// a label or dependency remove of version 2 as its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpBody {
    ProjectCreate(ProjectCreate),
    ProjectSet(ProjectSet),
    TaskCreate(TaskCreate),
    TaskSet(TaskSet),
    TaskLabel(TaskLabel),
    DepAdd(Dependency),
    DepRemove(Dependency),
    MemberSet(MemberSet),
    MemberInvite(MemberInvite),
    MemberRemove(MemberRemove),
}

/// The body of an op this version folds, or `None` for a kind or version it
/// does not know, or a body that does not decode: the fold skips those too.
pub fn decode_op(op: &Op) -> Option<OpBody> {
    if !op.is_supported() {
        return None;
    }
    let body =
        match op.kind {
            OpKind::ProjectCreate => decode_body(op).map(OpBody::ProjectCreate),
            OpKind::ProjectSet => decode_body(op).map(OpBody::ProjectSet),
            OpKind::TaskCreate => decode_body(op).map(OpBody::TaskCreate),
            OpKind::TaskSet => decode_task_set(op).map(OpBody::TaskSet),
            // Version 2 is an observed remove, whatever its target says.
            OpKind::TaskLabel if op.kind_ver == 2 => decode_body::<ObservedRemove<TaskLabel>>(op)
                .map(|body| {
                    OpBody::TaskLabel(TaskLabel {
                        change: LabelChange::Remove,
                        ..body.target
                    })
                }),
            OpKind::TaskLabel => decode_body(op).map(OpBody::TaskLabel),
            OpKind::DepAdd => decode_body(op).map(OpBody::DepAdd),
            OpKind::DepRemove if op.kind_ver == 2 => decode_body::<ObservedRemove<Dependency>>(op)
                .map(|body| OpBody::DepRemove(body.target)),
            OpKind::DepRemove => decode_body(op).map(OpBody::DepRemove),
            OpKind::MemberSet => decode_body(op).map(OpBody::MemberSet),
            OpKind::MemberInvite => decode_body(op).map(OpBody::MemberInvite),
            OpKind::MemberRemove => decode_body(op).map(OpBody::MemberRemove),
            OpKind::Unknown(_) => return None,
        };
    body.ok()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use crate::{
        AccountId, ActorId, Dependency, DeviceId, Hlc, LabelChange, Op, OpId, OpKind, ProjectId,
        SyncAccountId, TaskId, TaskLabel, TaskStatus, encode_body,
    };

    use super::{OpBody, decode_op};

    const TASK: TaskId = TaskId::from_bytes([2; 16]);

    fn op(kind: OpKind, kind_ver: u16, body: Vec<u8>) -> Op {
        let device = DeviceId::from_bytes([3; 16]);
        Op {
            id: OpId::from_bytes([4; 16]),
            device,
            actor: ActorId::from_bytes([5; 16]),
            hlc: Hlc::new(1, 0, device),
            project: ProjectId::from_bytes([1; 16]),
            kind,
            kind_ver,
            body,
        }
    }

    fn encoded<T: serde::Serialize>(body: &T) -> Vec<u8> {
        encode_body(body).expect("test body should encode")
    }

    #[test]
    fn every_known_kind_decodes() {
        let label = TaskLabel {
            task: TASK,
            label: "work".to_owned(),
            change: LabelChange::Add,
        };
        let dependency = Dependency {
            task: TASK,
            blocker: TaskId::from_bytes([6; 16]),
        };
        let member = crate::MemberSet {
            person: AccountId::from_bytes([7; 16]),
            name: Some("Dana".to_owned()),
            left: None,
        };
        let invite = crate::MemberInvite {
            person: AccountId::from_bytes([7; 16]),
            account: SyncAccountId::from_bytes([8; 32]),
        };
        assert_eq!(
            decode_op(&op(OpKind::TaskLabel, 1, encoded(&label))),
            Some(OpBody::TaskLabel(label))
        );
        assert_eq!(
            decode_op(&op(OpKind::DepAdd, 1, encoded(&dependency))),
            Some(OpBody::DepAdd(dependency.clone()))
        );
        assert_eq!(
            decode_op(&op(OpKind::DepRemove, 1, encoded(&dependency))),
            Some(OpBody::DepRemove(dependency))
        );
        assert_eq!(
            decode_op(&op(OpKind::MemberSet, 1, encoded(&member))),
            Some(OpBody::MemberSet(member))
        );
        assert_eq!(
            decode_op(&op(OpKind::MemberInvite, 1, encoded(&invite))),
            Some(OpBody::MemberInvite(invite))
        );
    }

    #[test]
    fn observed_removes_decode_as_removes_of_their_target() {
        let label = TaskLabel {
            task: TASK,
            label: "work".to_owned(),
            change: LabelChange::Add,
        };
        let body = crate::payload::ObservedRemove {
            target: label,
            observed_adds: BTreeSet::from([OpId::from_bytes([9; 16])]),
        };
        let Some(OpBody::TaskLabel(decoded)) = decode_op(&op(OpKind::TaskLabel, 2, encoded(&body)))
        else {
            panic!("a version 2 label op should decode");
        };
        assert_eq!(decoded.change, LabelChange::Remove);
        assert_eq!(decoded.label, "work");
    }

    #[test]
    fn a_legacy_task_set_reads_null_as_unchanged() {
        let mut fields = vec![(
            ciborium::Value::Text("task".to_owned()),
            ciborium::Value::serialized(&TASK).expect("task ID"),
        )];
        for name in ["title", "notes", "due", "priority", "assignee", "started"] {
            fields.push((
                ciborium::Value::Text(name.to_owned()),
                ciborium::Value::Null,
            ));
        }
        fields.push((
            ciborium::Value::Text("status".to_owned()),
            ciborium::Value::Text("active".to_owned()),
        ));
        let Some(OpBody::TaskSet(set)) = decode_op(&op(
            OpKind::TaskSet,
            1,
            encoded(&ciborium::Value::Map(fields)),
        )) else {
            panic!("a version 1 task.set should decode");
        };
        assert_eq!(set.status, Some(TaskStatus::Active));
        assert_eq!(set.notes, None);
        assert_eq!(set.due, None);
    }

    #[test]
    fn unknown_kinds_versions_and_bodies_are_none() {
        assert_eq!(
            decode_op(&op(
                OpKind::Unknown("task.comment".to_owned()),
                1,
                Vec::new()
            )),
            None
        );
        assert_eq!(decode_op(&op(OpKind::TaskSet, 9, encoded(&1))), None);
        assert_eq!(decode_op(&op(OpKind::TaskSet, 3, vec![0xff])), None);
    }
}
