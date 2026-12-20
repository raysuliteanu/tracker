//! The Inbox: the project created on first use, where tasks go when no
//! project is named.

use crate::{AccountId, Error, Op, OpMeta, ProjectId, View, add_project};

pub const INBOX_NAME: &str = "Inbox";

pub fn default_project(view: &View) -> Option<ProjectId> {
    view.projects
        .values()
        .find(|project| !project.archived && project.name == INBOX_NAME)
        .map(|project| project.id)
}

pub fn ensure_inbox(
    view: &View,
    project: ProjectId,
    owner: AccountId,
    meta: OpMeta,
) -> Result<Vec<Op>, Error> {
    if default_project(view).is_some() {
        return Ok(Vec::new());
    }
    add_project(view, project, INBOX_NAME.to_owned(), owner, meta).map(|op| vec![op])
}

#[cfg(test)]
mod tests {
    use crate::{AccountId, ActorId, DeviceId, Hlc, OpId, OpMeta, ProjectId, View, fold};

    use super::{default_project, ensure_inbox};

    #[test]
    fn first_run_creates_an_inbox_and_uses_it_as_the_default() {
        let inbox = ProjectId::from_bytes([1; 16]);
        let owner = AccountId::from_bytes([2; 16]);
        let device = DeviceId::from_bytes([3; 16]);
        let meta = OpMeta {
            id: OpId::from_bytes([4; 16]),
            device,
            actor: ActorId::from_bytes([2; 16]),
            hlc: Hlc::new(100, 0, device),
        };

        let ops = ensure_inbox(&View::default(), inbox, owner, meta)
            .expect("inbox creation should be valid");
        assert_eq!(ops.len(), 1);

        let view = fold(&ops).expect("inbox operation should fold");
        assert_eq!(default_project(&view), Some(inbox));
        assert!(
            ensure_inbox(&view, inbox, owner, meta)
                .expect("inbox exists")
                .is_empty()
        );
    }
}
