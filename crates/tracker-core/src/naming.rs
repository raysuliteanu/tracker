//! Task names such as `TRK-12` (ADR 0007): project keys, the numbers tasks
//! get within a project, and resolving a typed name back to a task.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::commands::{get_project, named_operation};
use crate::{
    Error, INBOX_NAME, Op, OpKind, OpMeta, ProjectId, ProjectSet, Task, TaskId, TaskSet, View,
};

const MAX_KEY_LENGTH: usize = 10;
/// New keys need two characters (TRK-123); older one-letter keys still work.
const MIN_NEW_KEY_LENGTH: usize = 2;
const INBOX_KEY: &str = "INBOX";
const FALLBACK_KEY: &str = "PRJ";
const MIN_SUFFIX_LENGTH: usize = 2;

/// Readable task names such as `TRK-12`, and every older name that still works.
///
/// A shared project whose owner's key another project here uses has a local
/// alias (sharing design §6.9): its tasks are shown and found by the alias,
/// and the owner's keys are a fallback that finds a task only when no name
/// shown here does, so that every name shown keeps its meaning.
pub struct TaskNames {
    current: BTreeMap<TaskId, (String, u32)>,
    holders: HashMap<(String, u32), BTreeSet<TaskId>>,
    /// Names by the owner's keys of a project shown by an alias.
    fallback: HashMap<(String, u32), BTreeSet<TaskId>>,
}

impl TaskNames {
    /// `aliases` are the store's local project aliases, which are not part
    /// of the view, since no op carries them.
    pub fn new(view: &View, aliases: &BTreeMap<ProjectId, String>) -> Self {
        let mut names = Self {
            current: BTreeMap::new(),
            holders: HashMap::new(),
            fallback: HashMap::new(),
        };
        for task in view.tasks.values() {
            let key = view
                .projects
                .get(&task.project)
                .and_then(|project| project.key.clone());
            let keys: Vec<String> = key
                .iter()
                .chain(view.former_keys.get(&task.project).into_iter().flatten())
                .cloned()
                .collect();
            let (shown, keys, fallback) = match aliases.get(&task.project) {
                Some(alias) => (Some(alias.clone()), vec![alias.clone()], keys),
                None => (key, keys, Vec::new()),
            };
            for number in task_numbers(view, task) {
                for key in &keys {
                    names
                        .holders
                        .entry((key.clone(), number))
                        .or_default()
                        .insert(task.id);
                }
                for key in &fallback {
                    names
                        .fallback
                        .entry((key.clone(), number))
                        .or_default()
                        .insert(task.id);
                }
            }
            if let (Some(key), Some(number)) = (shown, task.number) {
                names.current.insert(task.id, (key, number));
            }
        }
        names
    }

    /// The name to show for a task. If other tasks answer to the same name, it
    /// includes enough of the task ID to tell them apart.
    pub fn name(&self, task: TaskId) -> Option<String> {
        let name = self.current.get(&task)?;
        let (key, number) = name;
        let others: Vec<_> = self.holders[name]
            .iter()
            .filter(|other| **other != task)
            .map(|other| other.to_simple_string())
            .collect();
        if others.is_empty() {
            return Some(format!("{key}-{number}"));
        }
        let id = task.to_simple_string();
        let length = (MIN_SUFFIX_LENGTH..id.len())
            .find(|length| !others.iter().any(|other| other.starts_with(&id[..*length])))
            .unwrap_or(id.len());
        Some(format!("{key}-{number}.{}", &id[..length]))
    }

    /// Finds the tasks that a name can mean, or `None` if the input is not a name.
    pub fn resolve(&self, input: &str) -> Option<Vec<TaskId>> {
        let (name, suffix) = match input.split_once('.') {
            Some((name, suffix)) => (name, suffix.to_ascii_lowercase()),
            None => (input, String::new()),
        };
        let (key, number) = name.split_once('-')?;
        let key = normalize_key(key).ok()?;
        if !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number: u32 = number.parse().ok()?;
        let matching = |names: &HashMap<(String, u32), BTreeSet<TaskId>>| -> Vec<TaskId> {
            names
                .get(&(key.clone(), number))
                .into_iter()
                .flatten()
                .filter(|task| task.to_simple_string().starts_with(&suffix))
                .copied()
                .collect()
        };
        let shown = matching(&self.holders);
        Some(if shown.is_empty() {
            matching(&self.fallback)
        } else {
            shown
        })
    }
}

fn task_numbers<'a>(view: &'a View, task: &'a Task) -> impl Iterator<Item = u32> + 'a {
    task.number.into_iter().chain(
        view.former_numbers
            .get(&task.id)
            .into_iter()
            .flatten()
            .copied(),
    )
}

/// The next unused number in a project. Closed tasks keep theirs.
pub(crate) fn next_number(view: &View, project: ProjectId) -> u32 {
    view.tasks
        .values()
        .filter(|task| task.project == project)
        .flat_map(|task| task_numbers(view, task))
        .max()
        .unwrap_or(0)
        + 1
}

/// Validates a project key and converts it to upper case.
pub fn normalize_key(key: &str) -> Result<String, Error> {
    let valid = key.len() <= MAX_KEY_LENGTH
        && key.starts_with(|first: char| first.is_ascii_alphabetic())
        && key.bytes().all(|byte| byte.is_ascii_alphanumeric());
    if !valid {
        return Err(Error::InvalidField {
            field: "project key",
            reason: format!(
                "expected 1 to {MAX_KEY_LENGTH} letters or digits, starting with a letter"
            ),
        });
    }
    Ok(key.to_ascii_uppercase())
}

/// Validates a key for a new or changed project, or a local alias: at least
/// two characters.
pub fn normalize_new_key(key: &str) -> Result<String, Error> {
    match normalize_key(key) {
        Ok(key) if key.len() >= MIN_NEW_KEY_LENGTH => Ok(key),
        _ => Err(Error::InvalidField {
            field: "project key",
            reason: format!(
                "expected {MIN_NEW_KEY_LENGTH} to {MAX_KEY_LENGTH} letters or digits, starting with a letter"
            ),
        }),
    }
}

/// Returns the normalized key if no other project uses it or ever used it.
pub(crate) fn claim_key(view: &View, project: ProjectId, key: &str) -> Result<String, Error> {
    let key = normalize_new_key(key)?;
    if key_is_taken(view, project, &key) {
        return Err(Error::ProjectKeyTaken(key));
    }
    Ok(key)
}

fn key_is_taken(view: &View, project: ProjectId, key: &str) -> bool {
    view.projects
        .values()
        .any(|other| other.id != project && other.key.as_deref() == Some(key))
        || view
            .former_keys
            .iter()
            .any(|(other, keys)| *other != project && keys.contains(key))
}

/// Derives a free key: initials of a longer name, or the start of a single word.
pub(crate) fn derive_key(view: &View, project: ProjectId, name: &str) -> String {
    free_key(name, |key| key_is_taken(view, project, key))
}

/// Whether a key can be derived from `name`. If not, a new project gets
/// `PRJ`, `PRJ2` and so on (ADR 0018).
pub fn name_gives_key(name: &str) -> bool {
    normalize_new_key(&key_candidate(name)).is_ok()
}

/// Initials of a longer name, or the start of a single word, from its ASCII
/// letters and digits.
fn key_candidate(name: &str) -> String {
    let words: Vec<_> = name
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    if name.eq_ignore_ascii_case(INBOX_NAME) {
        INBOX_KEY.to_owned()
    } else if words.len() > 1 {
        words.iter().take(4).map(|word| &word[..1]).collect()
    } else {
        words.concat().chars().take(3).collect()
    }
}

/// The first key from `name`, then with 2, 3 and so on after it, that is not
/// `taken`.
fn free_key(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = normalize_new_key(&key_candidate(name)).unwrap_or_else(|_| FALLBACK_KEY.to_owned());
    let mut key = base.clone();
    let mut suffix = 2_u32;
    while taken(&key) {
        key = format!("{base}{suffix}");
        suffix += 1;
    }
    key
}

/// The local alias that a project shared with this store needs, derived
/// from its name as keys are (sharing design §6.9), or `None` if no other
/// project here shows its key or one of its former keys: by its key or a
/// former key unless it has an alias, else by its alias. The alias itself
/// is free against every key, former key and other alias here.
pub fn derive_alias(
    view: &View,
    project: ProjectId,
    aliases: &BTreeMap<ProjectId, String>,
) -> Option<String> {
    let shared = view.projects.get(&project)?;
    let own: BTreeSet<&String> = shared
        .key
        .iter()
        .chain(view.former_keys.get(&project).into_iter().flatten())
        .collect();
    let shown_elsewhere = |key: &str| {
        view.projects.values().any(|other| {
            other.id != project
                && match aliases.get(&other.id) {
                    Some(alias) => alias == key,
                    None => {
                        other.key.as_deref() == Some(key)
                            || view
                                .former_keys
                                .get(&other.id)
                                .is_some_and(|keys| keys.contains(key))
                    }
                }
        })
    };
    if !own.iter().any(|key| shown_elsewhere(key)) {
        return None;
    }
    Some(free_key(&shared.name, |key| {
        !alias_is_free(view, project, aliases, key) || own.iter().any(|own| own.as_str() == key)
    }))
}

/// Whether `alias` can be a project's local alias: no other project here
/// uses, used or shows it.
pub fn alias_is_free(
    view: &View,
    project: ProjectId,
    aliases: &BTreeMap<ProjectId, String>,
    alias: &str,
) -> bool {
    !key_is_taken(view, project, alias)
        && !aliases
            .iter()
            .any(|(other, taken)| *other != project && taken == alias)
}

pub fn set_project_key(
    view: &View,
    project: ProjectId,
    key: &str,
    meta: OpMeta,
) -> Result<Op, Error> {
    get_project(view, project)?;
    let key = claim_key(view, project, key)?;
    key_operation(project, key, meta)
}

fn key_operation(project: ProjectId, key: String, meta: OpMeta) -> Result<Op, Error> {
    named_operation(
        meta,
        project,
        OpKind::ProjectSet,
        &ProjectSet {
            key: Some(key),
            ..ProjectSet::default()
        },
    )
}

/// Names projects and tasks that were created before names existed, in creation
/// order. Tasks added later continue after the highest number in use.
pub fn assign_missing_names<E: From<Error>>(
    view: &View,
    mut next_meta: impl FnMut() -> Result<OpMeta, E>,
) -> Result<Vec<Op>, E> {
    let mut ops = Vec::new();
    // Tracks keys given out here, so that two projects cannot derive the same one.
    let mut keys = View {
        projects: view.projects.clone(),
        former_keys: view.former_keys.clone(),
        ..View::default()
    };
    for project in view
        .projects
        .values()
        .filter(|project| project.key.is_none())
    {
        let key = derive_key(&keys, project.id, &project.name);
        if let Some(project) = keys.projects.get_mut(&project.id) {
            project.key = Some(key.clone());
        }
        ops.push(key_operation(project.id, key, next_meta()?)?);
    }

    let mut unnamed: Vec<_> = view
        .tasks
        .values()
        .filter(|task| task.number.is_none())
        .collect();
    unnamed.sort_by_key(|task| (task.created, task.id));
    let mut numbers = BTreeMap::new();
    for task in unnamed {
        let number = numbers
            .entry(task.project)
            .or_insert_with(|| next_number(view, task.project));
        let mut set = TaskSet::new(task.id);
        set.number = Some(*number);
        *number += 1;
        ops.push(named_operation(
            next_meta()?,
            task.project,
            OpKind::TaskSet,
            &set,
        )?);
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use crate::{
        AccountId, ActorId, AddTask, DeviceId, Hlc, OpId, RecurrenceRule, add_project, add_task,
        complete_task, fold,
    };

    use super::*;

    const PROJECT: ProjectId = ProjectId::from_bytes([1; 16]);
    const TASK: TaskId = TaskId::from_bytes([3; 16]);

    fn meta(device: u8, wall_ms: u64) -> OpMeta {
        let mut id = [device; 16];
        id[8..].copy_from_slice(&wall_ms.to_be_bytes());
        let device = DeviceId::from_bytes([device; 16]);
        OpMeta {
            id: OpId::from_bytes(id),
            device,
            actor: ActorId::from_bytes([9; 16]),
            hlc: Hlc::new(wall_ms, 0, device),
        }
    }

    fn view(ops: &[Op]) -> View {
        fold(ops).expect("ops should fold")
    }

    fn add(ops: &mut Vec<Op>, task: TaskId, device: u8, wall_ms: u64) {
        let op = add_task(
            &view(ops),
            AddTask {
                project: PROJECT,
                task,
                title: "Task".to_owned(),
                notes: None,
                due: None,
                priority: None,
                labels: BTreeSet::new(),
                assignee: None,
                created: wall_ms,
                recurrence: Some(RecurrenceRule::Daily),
            },
            meta(device, wall_ms),
        )
        .expect("task should be valid");
        ops.push(op);
    }

    fn fixture() -> Vec<Op> {
        let mut ops = vec![
            add_project(
                &View::default(),
                PROJECT,
                "Work".to_owned(),
                AccountId::from_bytes([9; 16]),
                meta(1, 1),
            )
            .expect("project should be valid"),
        ];
        add(&mut ops, TASK, 1, 2);
        ops
    }

    #[test]
    fn keys_are_derived_from_the_name() {
        let view = View::default();
        for (name, key) in [
            ("tracker", "TRA"),
            ("Inbox", "INBOX"),
            ("YouTube channel", "YC"),
            ("a b c d e", "ABCD"),
            ("X", "PRJ"),
            ("2026 goals", "PRJ"),
            ("日本語", "PRJ"),
            ("", "PRJ"),
        ] {
            assert_eq!(derive_key(&view, PROJECT, name), key, "{name:?}");
        }
    }

    #[test]
    fn a_successor_numbered_on_two_devices_answers_to_both_names() {
        let base = fixture();
        let complete = |ops: &[Op], device, wall_ms| {
            complete_task(
                &view(ops),
                TASK,
                wall_ms,
                date(2026, 12, 15),
                meta(device, wall_ms),
                meta(device, wall_ms + 1),
            )
            .expect("task should complete")
        };
        let mut ops = base.clone();
        ops.extend(complete(&base, 1, 10));
        // The second device added another task first, so it uses the next number.
        let mut other = base.clone();
        add(&mut other, TaskId::from_bytes([4; 16]), 2, 20);
        let completed = complete(&other, 2, 30);
        ops.extend(other.drain(base.len()..));
        ops.extend(completed);

        let merged = view(&ops);
        let child = merged.tasks[&TASK]
            .occurrence_created
            .expect("successor exists");
        let names = TaskNames::new(&merged, &BTreeMap::new());
        assert_eq!(merged.tasks[&child].number, Some(2));
        assert_eq!(names.resolve("WOR-3"), Some(vec![child]));
        assert!(names.resolve("WOR-2").expect("a name").contains(&child));
        assert_eq!(next_number(&merged, PROJECT), 4);
    }

    #[test]
    fn only_names_are_resolved_as_names() {
        let view = view(&fixture());
        let names = TaskNames::new(&view, &BTreeMap::new());
        assert_eq!(names.name(TASK).as_deref(), Some("WOR-1"));
        for name in ["WOR-1", "wor-1", "WOR-1.03"] {
            assert_eq!(names.resolve(name), Some(vec![TASK]), "{name}");
        }
        for name in ["WOR-2", "WOR-1.ff", "NOPE-1"] {
            assert_eq!(names.resolve(name), Some(Vec::new()), "{name}");
        }
        for other in ["0303", "wor", "WOR-", "WOR-x", &TASK.to_string()] {
            assert_eq!(names.resolve(other).unwrap_or_default(), [], "{other}");
        }
        assert_eq!(names.resolve("0303"), None);
        assert_eq!(names.resolve(&TASK.to_string()), None);
    }

    const SHARED: ProjectId = ProjectId::from_bytes([2; 16]);
    const OTHER_SHARED: ProjectId = ProjectId::from_bytes([5; 16]);

    /// A project with `key` and `tasks` tasks, folded alone, as ops from
    /// another account arrive: the fold checks no key against this store's.
    fn project_ops(project: ProjectId, name: &str, key: &str, tasks: u8, device: u8) -> Vec<Op> {
        let mut ops = vec![
            crate::add_project_with_key(
                &View::default(),
                project,
                name.to_owned(),
                Some(key),
                AccountId::from_bytes([device; 16]),
                meta(device, 1),
            )
            .expect("project should be valid"),
        ];
        for number in 1..=tasks {
            let wall_ms = u64::from(number) + 1;
            let op = add_task(
                &view(&ops),
                AddTask {
                    project,
                    task: TaskId::from_bytes([device * 16 + number; 16]),
                    title: format!("{key} task {number}"),
                    notes: None,
                    due: None,
                    priority: None,
                    labels: BTreeSet::new(),
                    assignee: None,
                    created: wall_ms,
                    recurrence: None,
                },
                meta(device, wall_ms),
            )
            .expect("task should be valid");
            ops.push(op);
        }
        ops
    }

    fn task_of(device: u8, number: u8) -> TaskId {
        TaskId::from_bytes([device * 16 + number; 16])
    }

    /// Mine, YT with one task; shared, YT with two.
    fn collision() -> View {
        let mut ops = project_ops(PROJECT, "Yard", "YT", 1, 1);
        ops.extend(project_ops(SHARED, "YouTube channel", "YT", 2, 2));
        view(&ops)
    }

    #[test]
    fn a_shared_projects_alias_is_derived_from_its_name_and_free() {
        let view = collision();
        assert_eq!(
            derive_alias(&view, SHARED, &BTreeMap::new()).as_deref(),
            Some("YC")
        );
        let taken = BTreeMap::from([(OTHER_SHARED, "YC".to_owned())]);
        assert_eq!(derive_alias(&view, SHARED, &taken).as_deref(), Some("YC2"));

        let mut ops = project_ops(PROJECT, "Yard", "YC", 1, 1);
        ops.extend(project_ops(SHARED, "YouTube channel", "YT", 1, 2));
        let free = super::tests::view(&ops);
        assert_eq!(derive_alias(&free, SHARED, &BTreeMap::new()), None);
        assert_eq!(derive_alias(&free, PROJECT, &BTreeMap::new()), None);

        // A key this store used before is taken too.
        let mut ops = project_ops(PROJECT, "Yard", "YT", 1, 1);
        ops.push(
            set_project_key(&super::tests::view(&ops), PROJECT, "YD", meta(1, 50)).expect("key"),
        );
        ops.extend(project_ops(SHARED, "YouTube channel", "YT", 1, 2));
        let former = super::tests::view(&ops);
        assert_eq!(
            derive_alias(&former, SHARED, &BTreeMap::new()).as_deref(),
            Some("YC")
        );
    }

    #[test]
    fn of_two_shared_projects_with_one_key_only_the_second_needs_an_alias() {
        let mut ops = project_ops(SHARED, "YouTube channel", "YT", 1, 2);
        ops.extend(project_ops(OTHER_SHARED, "Yoga timetable", "YT", 1, 3));
        let view = view(&ops);

        assert_eq!(
            derive_alias(&view, SHARED, &BTreeMap::new()).as_deref(),
            Some("YC")
        );
        let aliases = BTreeMap::from([(SHARED, "YC".to_owned())]);
        assert_eq!(derive_alias(&view, OTHER_SHARED, &aliases), None);
    }

    #[test]
    fn an_aliased_project_is_named_by_its_alias_and_the_owners_key_falls_back() {
        let view = collision();
        let aliases = BTreeMap::from([(SHARED, "YC".to_owned())]);
        let names = TaskNames::new(&view, &aliases);

        assert_eq!(
            names.name(task_of(1, 1)).as_deref(),
            Some("YT-1"),
            "mine, as before"
        );
        assert_eq!(names.name(task_of(2, 1)).as_deref(), Some("YC-1"));
        assert_eq!(names.resolve("yc-2"), Some(vec![task_of(2, 2)]));
        assert_eq!(
            names.resolve("YT-1"),
            Some(vec![task_of(1, 1)]),
            "the name shown here wins"
        );
        assert_eq!(
            names.resolve("YT-2"),
            Some(vec![task_of(2, 2)]),
            "the owner's key where no name shown here takes it"
        );
        assert_eq!(names.resolve("YT-3"), Some(Vec::new()));

        let unaliased = TaskNames::new(&view, &BTreeMap::new());
        assert_eq!(
            unaliased.resolve("YT-1").map(|tasks| tasks.len()),
            Some(2),
            "without an alias the names collide"
        );
    }

    #[test]
    fn the_owners_key_is_ambiguous_when_two_aliased_projects_answer_to_it() {
        let mut ops = project_ops(PROJECT, "Yard", "YT", 1, 1);
        ops.extend(project_ops(SHARED, "YouTube channel", "YT", 2, 2));
        ops.extend(project_ops(OTHER_SHARED, "Yoga timetable", "YT", 2, 3));
        let view = view(&ops);
        let aliases = BTreeMap::from([(SHARED, "YC".to_owned()), (OTHER_SHARED, "YTT".to_owned())]);
        let names = TaskNames::new(&view, &aliases);

        assert_eq!(names.resolve("YT-2").map(|tasks| tasks.len()), Some(2));
        assert_eq!(
            derive_alias(
                &view,
                OTHER_SHARED,
                &BTreeMap::from([(SHARED, "YC".to_owned())])
            )
            .as_deref(),
            Some("YT2"),
            "mine still shows YT"
        );
        assert_eq!(names.resolve("YTT-2"), Some(vec![task_of(3, 2)]));
    }
}
