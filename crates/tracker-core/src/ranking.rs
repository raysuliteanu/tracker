//! The next list (§7): scores open tasks by due date, priority, activity and
//! blockers, or by explicit position, and keeps the factors so a front end can
//! explain the order (ADR 0001).

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{
    AccountId, Priority, ProjectId, RankingMode, Task, TaskId, TaskStatus, View, open_blockers,
};

const OVERDUE_BASE: i32 = 1_000;
const DUE_TODAY: i32 = 1_000;
const DUE_FUTURE_BASE: i32 = 100;
const DUE_FUTURE_DECAY: i32 = 5;
const ACTIVE_BONUS: i32 = 50;
const BLOCKED_PENALTY: i32 = -10_000;
const EXPLICIT_MAX_SCORE: i32 = 2_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RankFilter {
    pub project: Option<ProjectId>,
    pub label: Option<String>,
    pub assignees: Assignees,
}

/// Whose tasks are eligible (PRD §7.1). A task that is not eligible is left
/// out, not scored lower, and explicit positions are counted only among the
/// eligible tasks, so other people's tasks never move mine.
///
/// A person is a set of IDs: a store that adopted an account keeps tasks
/// assigned to its former local ID, since a join replaces the actor of ops
/// but never their bodies (ADR 0022), so
/// "mine" is every ID this store has written as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Assignees {
    /// Unassigned tasks and those assigned to the current person. Empty for a
    /// store with no identity yet, for which only unassigned tasks qualify.
    Me(BTreeSet<AccountId>),
    /// Every task, whoever it is assigned to.
    Everyone,
    /// Only the tasks assigned to this person.
    Person(BTreeSet<AccountId>),
}

impl Default for Assignees {
    // The safe default never shows another person's task.
    fn default() -> Self {
        Self::Me(BTreeSet::new())
    }
}

impl Assignees {
    pub fn includes(&self, task: &Task) -> bool {
        match self {
            Self::Me(me) => task.assignee.is_none_or(|assignee| me.contains(&assignee)),
            Self::Everyone => true,
            Self::Person(person) => task
                .assignee
                .is_some_and(|assignee| person.contains(&assignee)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorName {
    Due,
    Priority,
    Active,
    Blocked,
    Age,
    ExplicitPosition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Factor {
    pub name: FactorName,
    pub value: String,
    pub contribution: i32,
}

#[derive(Debug, Clone)]
pub struct RankedTask<'a> {
    pub task: &'a Task,
    pub score: i32,
    pub factors: Vec<Factor>,
    pub open_blockers: Vec<&'a Task>,
}

pub fn rank<'a>(view: &'a View, today: Date, filter: &RankFilter) -> Vec<RankedTask<'a>> {
    let explicit = explicit_positions(view, &filter.assignees);
    let label = filter.label.as_deref().map(crate::normalize_text);
    let mut ranked: Vec<_> = view
        .tasks
        .values()
        .filter(|task| eligible(task, &filter.assignees))
        .filter(|task| filter.project.is_none_or(|project| project == task.project))
        .filter(|task| {
            label
                .as_ref()
                .is_none_or(|label| task.labels.contains(label))
        })
        .filter_map(|task| {
            let project = view.projects.get(&task.project)?;
            if project.archived {
                return None;
            }
            let blockers = open_blockers(view, task.id);
            match project.ranking {
                RankingMode::Computed => Some(scored(task, today, blockers)),
                RankingMode::Explicit => {
                    let (position, count) = explicit.get(&task.id).copied()?;
                    Some(explicitly_scored(task, position, count, blockers))
                }
            }
        })
        .collect();

    ranked.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.task.created.cmp(&right.task.created))
            // Same millisecond: numbers count up in creation order (TRK-189).
            .then_with(|| left.task.number.cmp(&right.task.number))
            .then_with(|| left.task.id.cmp(&right.task.id))
    });
    ranked
}

fn eligible(task: &Task, assignees: &Assignees) -> bool {
    matches!(task.status, TaskStatus::Pending | TaskStatus::Active) && assignees.includes(task)
}

fn explicit_positions(view: &View, assignees: &Assignees) -> BTreeMap<TaskId, (usize, usize)> {
    let mut result = BTreeMap::new();
    for project in view.projects.values() {
        if project.archived || project.ranking != RankingMode::Explicit {
            continue;
        }
        let mut tasks: Vec<_> = view
            .tasks
            .values()
            .filter(|task| task.project == project.id && eligible(task, assignees))
            .collect();
        tasks.sort_by(|left, right| {
            match (&left.explicit_position, &right.explicit_position) {
                (Some(left), Some(right)) => left.cmp(right),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| left.id.cmp(&right.id))
        });
        let count = tasks.len();
        result.extend(
            tasks
                .into_iter()
                .enumerate()
                .map(|(position, task)| (task.id, (position, count))),
        );
    }
    result
}

fn explicitly_scored<'a>(
    task: &'a Task,
    position: usize,
    count: usize,
    open_blockers: Vec<&'a Task>,
) -> RankedTask<'a> {
    let position_score = if count <= 1 {
        EXPLICIT_MAX_SCORE
    } else {
        EXPLICIT_MAX_SCORE - (position as i32 * EXPLICIT_MAX_SCORE / (count as i32 - 1))
    };
    let value = task.explicit_position.as_deref().map_or_else(
        || format!("unpositioned ({}/{count})", position + 1),
        |key| format!("{key} ({}/{count})", position + 1),
    );
    let mut factors = vec![Factor {
        name: FactorName::ExplicitPosition,
        value,
        contribution: position_score,
    }];
    if !open_blockers.is_empty() {
        factors.push(blocked_factor(true));
    }
    let score = factors.iter().map(|factor| factor.contribution).sum();
    RankedTask {
        task,
        score,
        factors,
        open_blockers,
    }
}

fn scored<'a>(task: &'a Task, today: Date, open_blockers: Vec<&'a Task>) -> RankedTask<'a> {
    let blocked = !open_blockers.is_empty();
    let due_value = task
        .due
        .map_or_else(|| "none".to_owned(), |date| date.to_string());
    let due = task
        .due
        .map_or(0, |date| due_score((date - today).get_days()));
    let priority_value = task.priority.map_or("none", Priority::as_str).to_owned();
    let priority = task.priority.map_or(0, priority_score);
    let active = if task.status == TaskStatus::Active {
        ACTIVE_BONUS
    } else {
        0
    };
    let factors = vec![
        Factor {
            name: FactorName::Due,
            value: due_value,
            contribution: due,
        },
        Factor {
            name: FactorName::Priority,
            value: priority_value,
            contribution: priority,
        },
        Factor {
            name: FactorName::Active,
            value: (active != 0).to_string(),
            contribution: active,
        },
        blocked_factor(blocked),
        Factor {
            name: FactorName::Age,
            value: task.created.to_string(),
            contribution: 0,
        },
    ];
    let score = factors.iter().map(|factor| factor.contribution).sum();
    RankedTask {
        task,
        score,
        factors,
        open_blockers,
    }
}

fn blocked_factor(blocked: bool) -> Factor {
    Factor {
        name: FactorName::Blocked,
        value: blocked.to_string(),
        contribution: if blocked { BLOCKED_PENALTY } else { 0 },
    }
}

const fn priority_score(priority: Priority) -> i32 {
    match priority {
        Priority::Low => 100,
        Priority::Medium => 200,
        Priority::High => 300,
    }
}

fn due_score(days: i32) -> i32 {
    if days < 0 {
        OVERDUE_BASE + days.saturating_abs().min(365)
    } else if days == 0 {
        DUE_TODAY
    } else {
        (DUE_FUTURE_BASE - days.saturating_mul(DUE_FUTURE_DECAY)).max(0)
    }
}
