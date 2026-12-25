//! What a person may write in a shared project (encryption specification,
//! Sharing, Authorship rule 4) is refused in the write path every front end
//! shares, before any op is stored.

#![allow(clippy::expect_used)]

use tracker_app::{
    Context,
    error::AppError,
    projects::{ProjectChange, change_project},
};
use tracker_core::{AccountId, ProjectId, RankingMode, SyncAccountId};
use tracker_store::{SharedProject, SharedRole, Store};

fn context() -> (tempfile::TempDir, Context) {
    let dir = tempfile::tempdir().expect("temporary directory");
    let store = Store::open(dir.path().join("tracker.db")).expect("open store");
    (dir, Context::with_store(store))
}

/// A project named Work (key WK), held as `role`.
fn shared_project(context: &mut Context, role: SharedRole) -> ProjectId {
    let (project, _) = change_project(
        context,
        ProjectChange::Add {
            name: "Work".to_owned(),
            key: Some("WK".to_owned()),
        },
    )
    .expect("add a project");
    context
        .store
        .replace_shared_projects(&[SharedProject {
            project,
            stream: [1; 32],
            owner: SyncAccountId::from_bytes([2; 32]),
            owner_key: [3; 32],
            role,
        }])
        .expect("share it");
    project
}

fn op_count(context: &Context) -> usize {
    context.store.all_ops().expect("ops").len()
}

fn settings() -> [ProjectChange; 4] {
    let project = || "WK".to_owned();
    [
        ProjectChange::Rename {
            project: project(),
            name: "Job".to_owned(),
        },
        ProjectChange::Ranking {
            project: project(),
            mode: RankingMode::Explicit,
        },
        ProjectChange::Key {
            project: project(),
            key: "JOB".to_owned(),
        },
        ProjectChange::Archive { project: project() },
    ]
}

#[test]
fn a_member_changes_no_project_setting() {
    for left in [false, true] {
        let (_dir, mut context) = context();
        shared_project(&mut context, SharedRole::Joined { left });
        let before = op_count(&context);

        for change in settings() {
            let error = change_project(&mut context, change.clone()).expect_err("refused");
            assert_eq!(AppError::exit_code(&error), 4, "{change:?}: {error}");
            let message = error.to_string();
            assert!(message.contains("Work is shared with you"), "{message}");
            assert!(message.contains("only its owner can"), "{message}");
            if matches!(change, ProjectChange::Key { .. }) {
                assert!(message.contains("tracker share alias WK"), "{message}");
            }
            assert_eq!(op_count(&context), before, "{change:?} wrote nothing");
        }
    }
}

#[test]
fn an_owner_and_a_personal_project_keep_every_setting() {
    for role in [Some(SharedRole::Own), None] {
        let (_dir, mut context) = context();
        match role {
            Some(role) => {
                shared_project(&mut context, role);
            }
            None => {
                change_project(
                    &mut context,
                    ProjectChange::Add {
                        name: "Work".to_owned(),
                        key: Some("WK".to_owned()),
                    },
                )
                .expect("add a project");
            }
        }
        for change in settings() {
            change_project(&mut context, change.clone())
                .unwrap_or_else(|error| panic!("{change:?}: {error}"));
        }
    }
}

#[test]
fn a_display_name_is_set_only_by_its_own_person() {
    let (_dir, mut context) = context();
    let project = shared_project(&mut context, SharedRole::Own);
    let before = op_count(&context);
    let other = AccountId::from_bytes([9; 16]);

    let error = context
        .write(|writer| {
            let mut meta = writer.next_meta()?;
            meta.actor = tracker_core::ActorId::from(other.into_uuid());
            // `set_member_name` names the actor's own person: here another.
            let op =
                tracker_core::set_member_name(writer.view(), project, "Dana".to_owned(), meta)?;
            writer.append(&op)
        })
        .expect_err("another person's member.set");

    assert_eq!(AppError::exit_code(&error), 4, "{error}");
    assert!(error.to_string().contains("their own"), "{error}");
    assert_eq!(op_count(&context), before);
    context
        .write(|writer| {
            let meta = writer.next_meta()?;
            let op = tracker_core::set_member_name(writer.view(), project, "Ray".to_owned(), meta)?;
            writer.append(&op)
        })
        .expect("my own name");
}

#[test]
fn a_member_writes_tasks_and_only_their_own_ops() {
    let (_dir, mut context) = context();
    let project = shared_project(&mut context, SharedRole::Joined { left: false });
    let before = op_count(&context);

    let error = context
        .write(|writer| {
            let mut meta = writer.next_meta()?;
            meta.actor = tracker_core::ActorId::from_bytes([9; 16]);
            let op =
                tracker_core::set_member_name(writer.view(), project, "Dana".to_owned(), meta)?;
            writer.append(&op)
        })
        .expect_err("an op in another person's name");
    assert_eq!(AppError::exit_code(&error), 4, "{error}");
    assert_eq!(op_count(&context), before);

    tracker_app::tasks::add_task(
        &mut context,
        tracker_app::tasks::NewTask {
            project: Some("WK".to_owned()),
            title: "Still mine to add".to_owned(),
            ..tracker_app::tasks::NewTask::default()
        },
    )
    .expect("a member adds tasks");
}

#[test]
fn a_member_removes_no_one() {
    let (_dir, mut context) = context();
    let project = shared_project(&mut context, SharedRole::Joined { left: false });
    let before = op_count(&context);

    let error = context
        .write(|writer| {
            let meta = writer.next_meta()?;
            let op = tracker_core::remove_member(
                writer.view(),
                project,
                AccountId::from_bytes([9; 16]),
                SyncAccountId::from_bytes([8; 32]),
                meta,
            )?;
            writer.append(&op)
        })
        .expect_err("a member's member.remove");

    assert_eq!(AppError::exit_code(&error), 4, "{error}");
    assert!(error.to_string().contains("only its owner"), "{error}");
    assert_eq!(op_count(&context), before);
}

#[test]
fn no_task_is_assigned_to_a_removed_person() {
    let (_dir, mut context) = context();
    let project = shared_project(&mut context, SharedRole::Own);
    let dana = AccountId::from_bytes([9; 16]);
    let account = SyncAccountId::from_bytes([8; 32]);
    let added = tracker_app::tasks::add_task(
        &mut context,
        tracker_app::tasks::NewTask {
            project: Some("WK".to_owned()),
            title: "Cut the trailer".to_owned(),
            ..tracker_app::tasks::NewTask::default()
        },
    )
    .expect("a task");
    let task = added.name.clone();
    // Dana was invited and said her name, as her acceptance does.
    context
        .write(|writer| {
            let meta = writer.next_meta()?;
            let op = tracker_core::invite_member(writer.view(), project, dana, account, meta)?;
            writer.append(&op)
        })
        .expect("invited");
    context
        .store
        .replace_shared_projects(&[])
        .expect("unshared for the name op");
    context
        .write(|writer| {
            let mut meta = writer.next_meta()?;
            meta.actor = tracker_core::ActorId::from(dana.into_uuid());
            let op =
                tracker_core::set_member_name(writer.view(), project, "Dana".to_owned(), meta)?;
            writer.append(&op)
        })
        .expect("Dana's name");
    shared_project_again(&mut context, project);
    tracker_app::tasks::assign_tasks(&mut context, std::slice::from_ref(&task), Some("Dana"))
        .expect("Dana is a member");

    context
        .write(|writer| {
            let meta = writer.next_meta()?;
            let op = tracker_core::remove_member(writer.view(), project, dana, account, meta)?;
            writer.append(&op)
        })
        .expect("removed");
    let before = op_count(&context);

    let error =
        tracker_app::tasks::assign_tasks(&mut context, std::slice::from_ref(&task), Some("Dana"))
            .expect_err("refused");

    assert_eq!(AppError::exit_code(&error), 4, "{error}");
    assert!(
        error.to_string().contains("Dana was removed from Work"),
        "{error}"
    );
    assert_eq!(op_count(&context), before);
}

/// A roster entry as a verified one is stored; the entry's text is not read.
fn entry(index: u64, record: tracker_store::RosterRecord) -> tracker_store::RosterEntryRecord {
    tracker_store::RosterEntryRecord {
        index,
        record,
        entry: format!(r#"{{"index":{index}}}"#),
    }
}

#[test]
fn a_project_has_others_while_its_roster_lists_a_current_member_besides_me() {
    use tracker_store::RosterRecord;
    let (_dir, mut context) = context();
    let project = shared_project(&mut context, SharedRole::Own);
    let me = context.identity().expect("me");
    let others = |context: &Context| {
        let view = context.view().expect("view");
        context
            .with_others(&view, &context.identity().expect("me"))
            .expect("others")
            .has_others(project)
    };
    let owner = SyncAccountId::from_bytes([2; 32]);
    let dana = SyncAccountId::from_bytes([8; 32]);
    context
        .store
        .commit_roster_entries(
            owner,
            &[1; 32],
            &[entry(
                1,
                RosterRecord::Owner {
                    account_key: [3; 32],
                    person: me.current.expect("the project's ops made me"),
                    epoch: 1,
                },
            )],
        )
        .expect("roster");
    assert!(!others(&context), "only me on the roster");

    let add = entry(
        2,
        RosterRecord::Add {
            account: dana,
            account_key: [4; 32],
            person: AccountId::from_bytes([9; 16]),
            epoch: 1,
        },
    );
    context
        .store
        .commit_roster_entries(owner, &[1; 32], std::slice::from_ref(&add))
        .expect("Dana added");
    assert!(others(&context), "Dana, invited");

    context
        .store
        .commit_roster_entries(
            owner,
            &[1; 32],
            &[entry(
                3,
                RosterRecord::Remove {
                    account: dana,
                    new_epoch: 2,
                },
            )],
        )
        .expect("Dana removed");
    assert!(!others(&context), "the roster lists Dana still, removed");
}

fn shared_project_again(context: &mut Context, project: ProjectId) {
    context
        .store
        .replace_shared_projects(&[SharedProject {
            project,
            stream: [1; 32],
            owner: SyncAccountId::from_bytes([2; 32]),
            owner_key: [3; 32],
            role: SharedRole::Own,
        }])
        .expect("share it");
}
