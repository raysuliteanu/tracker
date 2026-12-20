#![allow(clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use tracker_core::{
    AccountId, DependencyRegister, DeviceId, FactorName, Hlc, OpId, Project, ProjectId, RankFilter,
    RankingMode, Stamp, Task, TaskId, TaskStatus, View, parse_due_date, rank,
};

#[derive(Deserialize)]
struct Fixture {
    today: String,
    projects: Vec<FixtureProject>,
    tasks: Vec<FixtureTask>,
    expected: Vec<Expected>,
}

#[derive(Deserialize)]
struct FixtureProject {
    id: u8,
    name: String,
    ranking: Option<String>,
    archived: bool,
}

#[derive(Deserialize)]
struct FixtureTask {
    id: u8,
    project: u8,
    title: String,
    status: String,
    due: Option<String>,
    priority: Option<String>,
    labels: Vec<String>,
    created: u64,
    position: Option<String>,
}

#[derive(Deserialize)]
struct Expected {
    id: u8,
    score: i32,
}

fn fixture() -> Fixture {
    serde_json::from_slice(include_bytes!("fixtures/ranking-computed.json"))
        .expect("ranking fixture should be valid JSON")
}

fn explicit_fixture() -> Fixture {
    serde_json::from_slice(include_bytes!("fixtures/ranking-explicit.json"))
        .expect("ranking fixture should be valid JSON")
}

fn view(fixture: &Fixture) -> View {
    let projects = fixture
        .projects
        .iter()
        .map(|project| {
            let id = ProjectId::from_bytes([project.id; 16]);
            (
                id,
                Project {
                    key: None,
                    id,
                    name: project.name.clone(),
                    owner: AccountId::from_bytes([255; 16]),
                    ranking: if project.ranking.as_deref() == Some("explicit") {
                        RankingMode::Explicit
                    } else {
                        RankingMode::Computed
                    },
                    archived: project.archived,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let tasks = fixture
        .tasks
        .iter()
        .map(|task| {
            let id = TaskId::from_bytes([task.id; 16]);
            (
                id,
                Task {
                    number: None,
                    id,
                    project: ProjectId::from_bytes([task.project; 16]),
                    title: task.title.clone(),
                    notes: None,
                    status: match task.status.as_str() {
                        "pending" => TaskStatus::Pending,
                        "active" => TaskStatus::Active,
                        "waiting" => TaskStatus::Waiting,
                        "done" => TaskStatus::Done,
                        "cancelled" => TaskStatus::Cancelled,
                        _ => panic!("invalid fixture status"),
                    },
                    due: task.due.as_deref().map(|date| {
                        parse_due_date(date).expect("fixture due date should be valid")
                    }),
                    priority: task.priority.as_deref().map(|priority| {
                        priority.parse().expect("fixture priority should be valid")
                    }),
                    labels: BTreeSet::from_iter(task.labels.iter().cloned()),
                    assignee: None,
                    created: task.created,
                    started: None,
                    completed: None,
                    explicit_position: task.position.clone(),
                    recurrence: None,
                    occurrence_created: None,
                },
            )
        })
        .collect();
    View {
        projects,
        tasks,
        ..View::default()
    }
}

fn add_dependency(view: &mut View, task: u8, blocker: u8) {
    let device = DeviceId::from_bytes([254; 16]);
    view.dependencies.insert(
        (
            TaskId::from_bytes([task; 16]),
            TaskId::from_bytes([blocker; 16]),
        ),
        DependencyRegister {
            membership: tracker_core::LabelRegister {
                adds: BTreeSet::from([Stamp {
                    hlc: Hlc::new(1, 0, device),
                    op: OpId::from_bytes([255; 16]),
                }]),
                ..Default::default()
            },
            ..DependencyRegister::default()
        },
    );
}

#[test]
fn computed_ranking_matches_golden_fixture() {
    let fixture = fixture();
    let view = view(&fixture);
    let today = parse_due_date(&fixture.today).expect("fixture today should be valid");

    let actual: Vec<_> = rank(&view, today, &RankFilter::default())
        .into_iter()
        .map(|ranked| (ranked.task.id.as_bytes()[0], ranked.score))
        .collect();
    let expected: Vec<_> = fixture
        .expected
        .iter()
        .map(|expected| (expected.id, expected.score))
        .collect();

    assert_eq!(actual, expected);
}

#[test]
fn explicit_project_merges_onto_the_shared_scale() {
    let fixture = explicit_fixture();
    let view = view(&fixture);
    let today = parse_due_date(&fixture.today).expect("fixture today should be valid");

    let ranked = rank(&view, today, &RankFilter::default());
    let actual: Vec<_> = ranked
        .iter()
        .map(|ranked| (ranked.task.id.as_bytes()[0], ranked.score))
        .collect();
    let expected: Vec<_> = fixture
        .expected
        .iter()
        .map(|expected| (expected.id, expected.score))
        .collect();
    assert_eq!(actual, expected);

    let explicit = &ranked[0];
    assert_eq!(explicit.factors[0].name, FactorName::ExplicitPosition);
    assert_eq!(explicit.factors[0].contribution, explicit.score);

    let filtered = rank(
        &view,
        today,
        &RankFilter {
            project: Some(ProjectId::from_bytes([201; 16])),
            label: None,
        },
    );
    assert_eq!(filtered.len(), 3);
    assert_eq!(filtered[0].score, 2_000);
}

#[test]
fn explanations_sum_to_the_score_and_include_every_factor() {
    let fixture = fixture();
    let view = view(&fixture);
    let today = parse_due_date(&fixture.today).expect("fixture today should be valid");
    let ranked = rank(&view, today, &RankFilter::default());

    for task in ranked {
        assert_eq!(
            task.factors
                .iter()
                .map(|factor| factor.contribution)
                .sum::<i32>(),
            task.score
        );
        assert_eq!(
            task.factors
                .iter()
                .map(|factor| factor.name)
                .collect::<Vec<_>>(),
            vec![
                FactorName::Due,
                FactorName::Priority,
                FactorName::Active,
                FactorName::Blocked,
                FactorName::Age,
            ]
        );
        assert!(!task.factors.iter().any(|factor| factor.value.is_empty()));
    }
}

#[test]
fn blocked_factor_exists_and_contributes_zero_before_dependencies() {
    let fixture = fixture();
    let view = view(&fixture);
    let today = parse_due_date(&fixture.today).expect("fixture today should be valid");

    for task in rank(&view, today, &RankFilter::default()) {
        let blocked = task
            .factors
            .iter()
            .find(|factor| factor.name == FactorName::Blocked)
            .expect("computed score should include blocked factor");
        assert_eq!(blocked.value, "false");
        assert_eq!(blocked.contribution, 0);
    }
}

#[test]
fn blocked_computed_tasks_rank_last_and_name_open_blockers() {
    let fixture = fixture();
    let mut view = view(&fixture);
    add_dependency(&mut view, 1, 2);
    let today = parse_due_date(&fixture.today).expect("fixture today should be valid");

    let ranked = rank(&view, today, &RankFilter::default());
    let blocked = ranked.last().expect("blocked task should remain listed");

    assert_eq!(blocked.task.id.as_bytes()[0], 1);
    assert_eq!(blocked.score, -8_649);
    assert_eq!(
        blocked
            .open_blockers
            .iter()
            .map(|task| task.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Today"]
    );
    assert!(
        ranked[..ranked.len() - 1]
            .iter()
            .all(|task| task.score >= 0)
    );
    assert_eq!(
        blocked
            .factors
            .iter()
            .find(|factor| factor.name == FactorName::Blocked)
            .expect("blocked factor")
            .contribution,
        -10_000
    );
}

#[test]
fn blocked_explicit_tasks_rank_below_all_unblocked_tasks() {
    let fixture = explicit_fixture();
    let mut view = view(&fixture);
    add_dependency(&mut view, 10, 11);
    let today = parse_due_date(&fixture.today).expect("fixture today should be valid");

    let ranked = rank(&view, today, &RankFilter::default());
    let blocked = ranked.last().expect("blocked task should remain listed");

    assert_eq!(blocked.task.id.as_bytes()[0], 10);
    assert_eq!(blocked.score, -8_000);
    assert_eq!(blocked.open_blockers[0].title, "Explicit middle");
    assert_eq!(
        blocked
            .factors
            .iter()
            .map(|factor| factor.contribution)
            .sum::<i32>(),
        blocked.score
    );
}

#[test]
fn project_and_label_filters_narrow_without_rescoring() {
    let fixture = fixture();
    let view = view(&fixture);
    let today = parse_due_date(&fixture.today).expect("fixture today should be valid");
    let all = rank(&view, today, &RankFilter::default());
    let filtered = rank(
        &view,
        today,
        &RankFilter {
            project: Some(ProjectId::from_bytes([200; 16])),
            label: Some("work".to_owned()),
        },
    );

    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0].score, all[0].score);
    assert!(
        filtered
            .iter()
            .all(|task| task.task.labels.contains("work"))
    );
}

// TRK-189: tasks with the same score and created time ranked by their random
// IDs. Names count up in creation order, so INBOX-1 now comes before INBOX-2.
#[test]
fn equal_tasks_created_in_the_same_millisecond_rank_by_number() {
    let mut view = view(&fixture());
    let mut template = view
        .tasks
        .values()
        .next()
        .cloned()
        .expect("fixture has tasks");
    template.status = TaskStatus::Pending;
    template.due = None;
    template.priority = None;
    template.labels = BTreeSet::new();
    template.explicit_position = None;
    template.created = 1;
    view.projects
        .get_mut(&template.project)
        .expect("task's project")
        .ranking = RankingMode::Computed;
    view.tasks.clear();
    // The lower number has the higher ID, so ID order alone gets it wrong.
    for (byte, number) in [(9_u8, 1_u32), (1, 2)] {
        let id = TaskId::from_bytes([byte; 16]);
        view.tasks.insert(
            id,
            Task {
                id,
                number: Some(number),
                ..template.clone()
            },
        );
    }

    let today = parse_due_date(&fixture().today).expect("fixture today should be valid");
    let numbers: Vec<_> = rank(&view, today, &RankFilter::default())
        .iter()
        .map(|ranked| ranked.task.number)
        .collect();
    assert_eq!(numbers, [Some(1), Some(2)]);
}
