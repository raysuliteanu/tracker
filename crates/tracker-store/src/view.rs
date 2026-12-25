//! The view tables derived from the log: applying an op to them, loading
//! them into a `View`, and rebuilding them from the whole log.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use tracker_core::{
    AccountId, DependencyRegister, Entity, FieldMeta, Invitation, LabelRegister, Op, Person,
    PersonField, Priority, Project, ProjectField, ProjectId, RankingMode, Stamp, SyncAccountId,
    Task, TaskField, TaskId, TaskStatus, View, affected_entities, fold, parse_due_date,
};
use uuid::Uuid;

use crate::{
    Error, Store,
    log::{StoredOp, all_ops_from, read_ops, to_i64},
};

impl Store {
    /// Updates the view for an op that is already in the log. It may be older than
    /// ops that the view includes.
    pub fn apply_op(&mut self, op: &Op) -> Result<(), Error> {
        let transaction = self.connection_mut().transaction()?;
        refold_affected(&transaction, affected_entities(op))?;
        transaction.commit()?;
        Ok(())
    }

    pub fn load_view(&self) -> Result<View, Error> {
        load_view(self.connection(), true)
    }

    pub fn load_summary(&self) -> Result<View, Error> {
        load_view(self.connection(), false)
    }

    pub fn rebuild(&mut self) -> Result<(), Error> {
        let transaction = self.connection_mut().transaction()?;
        transaction.execute_batch(
            "DROP TABLE task_fts; DROP TABLE task_deps; DROP TABLE task_labels; DROP TABLE field_meta; DROP TABLE tasks; DROP TABLE projects; DROP TABLE former_names; DROP TABLE op_entities; DROP TABLE people; DROP TABLE person_meta;",
        )?;
        transaction.execute_batch(VIEW_SCHEMA)?;
        transaction.execute_batch(RECURRENCE_SCHEMA)?;
        transaction.execute_batch(OCCURRENCE_SCHEMA)?;
        transaction.execute_batch(DEPENDENCY_SCHEMA)?;
        transaction.execute_batch(FTS_SCHEMA)?;
        transaction.execute_batch(NAMES_SCHEMA)?;
        transaction.execute_batch(ENTITY_SCHEMA)?;
        transaction.execute_batch(PEOPLE_SCHEMA)?;
        transaction.execute_batch(PEOPLE_REMOVED_SCHEMA)?;
        transaction.execute_batch(TASK_CREATOR_SCHEMA)?;
        reindex_and_refold_all(&transaction)?;
        transaction.commit()?;
        Ok(())
    }
}

/// Replaces the whole view. The entity index must be complete.
pub(crate) fn refold_all(connection: &Connection) -> Result<(), Error> {
    connection.execute_batch(
        "DELETE FROM task_fts; DELETE FROM task_deps; DELETE FROM task_labels; DELETE FROM field_meta; DELETE FROM tasks; DELETE FROM projects; DELETE FROM former_names; DELETE FROM people; DELETE FROM person_meta;",
    )?;
    insert_view(connection, &fold(&all_ops_from(connection)?)?)
}

pub(crate) fn reindex_and_refold_all(connection: &Connection) -> Result<(), Error> {
    connection.execute_batch("DELETE FROM op_entities;")?;
    for op in all_ops_from(connection)? {
        index_op(connection, &op)?;
    }
    refold_all(connection)
}

/// Replaces the view of the given entities and of everything linked to them. It
/// reads only their ops, not the whole log.
pub(crate) fn refold_affected(
    connection: &Connection,
    changed: BTreeSet<Entity>,
) -> Result<(), Error> {
    let mut pending: Vec<Entity> = changed.iter().copied().collect();
    let mut entities = changed;
    let mut ops = BTreeMap::new();
    let mut statement = connection.prepare(
        "SELECT id, device, actor, wall_ms, counter, project, kind, kind_ver, body,
                received_at, origin
         FROM op_entities JOIN ops ON ops.id = op_entities.op_id
         WHERE entity_kind = ?1 AND entity_id = ?2",
    )?;
    while let Some(entity) = pending.pop() {
        let (kind, id) = entity_key(entity);
        for StoredOp { op, .. } in read_ops(&mut statement, [kind, &id])? {
            if ops.contains_key(&op.id) {
                continue;
            }
            for linked in affected_entities(&op) {
                if entities.insert(linked) {
                    pending.push(linked);
                }
            }
            ops.insert(op.id, op);
        }
    }
    if entities.is_empty() {
        return Ok(());
    }
    delete_entities(connection, &entities)?;
    let ops: Vec<Op> = ops.into_values().collect();
    insert_view(connection, &fold(&ops)?)
}

/// Records which entities an op affects. Every op in the log must be indexed.
pub(crate) fn index_op(connection: &Connection, op: &Op) -> Result<(), Error> {
    let mut statement = connection
        .prepare("INSERT INTO op_entities (entity_kind, entity_id, op_id) VALUES (?1, ?2, ?3)")?;
    for entity in affected_entities(op) {
        let (kind, id) = entity_key(entity);
        statement.execute([kind, &id, &op.id.to_string()])?;
    }
    Ok(())
}

fn entity_key(entity: Entity) -> (&'static str, String) {
    match entity {
        Entity::Project(project) => ("project", project.to_string()),
        Entity::Task(task) => ("task", task.to_string()),
    }
}

fn delete_entities(connection: &Connection, entities: &BTreeSet<Entity>) -> Result<(), Error> {
    let mut project = connection.prepare("DELETE FROM projects WHERE id = ?1")?;
    let mut task = connection.prepare("DELETE FROM tasks WHERE id = ?1")?;
    let mut labels = connection.prepare("DELETE FROM task_labels WHERE task_id = ?1")?;
    // Both ends of a dependency are linked, so its other end is also in `entities`.
    let mut dependencies = connection.prepare("DELETE FROM task_deps WHERE task_id = ?1")?;
    let mut meta =
        connection.prepare("DELETE FROM field_meta WHERE entity_kind = ?1 AND entity_id = ?2")?;
    let mut names =
        connection.prepare("DELETE FROM former_names WHERE entity_kind = ?1 AND entity_id = ?2")?;
    // People belong to their project's state, so they go with it.
    let mut people = connection.prepare("DELETE FROM people WHERE project = ?1")?;
    let mut person_meta = connection.prepare("DELETE FROM person_meta WHERE project = ?1")?;
    let mut indexed_tasks = Vec::new();
    for entity in entities {
        let (kind, id) = entity_key(*entity);
        meta.execute([kind, &id])?;
        names.execute([kind, &id])?;
        match entity {
            Entity::Project(_) => {
                project.execute([&id])?;
                people.execute([&id])?;
                person_meta.execute([&id])?;
            }
            Entity::Task(_) => {
                labels.execute([&id])?;
                dependencies.execute([&id])?;
                if task.execute([&id])? > 0 {
                    indexed_tasks.push(id);
                }
            }
        }
    }
    if !indexed_tasks.is_empty() {
        // FTS5 cannot look up a row by `id`, so find all of them in one scan.
        connection.execute(
            "DELETE FROM task_fts WHERE id IN (SELECT value FROM json_each(?1))",
            [serde_json::to_string(&indexed_tasks)?],
        )?;
    }
    Ok(())
}

/// Adds every row of `view`. The caller has deleted any rows it replaces.
fn insert_view(connection: &Connection, view: &View) -> Result<(), Error> {
    let mut project_statement = connection.prepare(
        "INSERT INTO projects (id, name, owner, ranking, archived, key) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for project in view.projects.values() {
        project_statement.execute(rusqlite::params![
            project.id.to_string(),
            project.name,
            project.owner.to_string(),
            match project.ranking {
                RankingMode::Computed => "computed",
                RankingMode::Explicit => "explicit",
            },
            project.archived,
            project.key,
        ])?;
    }

    let mut task_statement = connection.prepare(
        "INSERT INTO tasks (
            id, project, title, notes, status, due, priority, assignee, created,
            started, completed, explicit_position, recurrence, occurrence_created, number,
            creator
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )?;
    let mut fts_statement =
        connection.prepare("INSERT INTO task_fts (id, title, notes) VALUES (?1, ?2, ?3)")?;
    for task in view.tasks.values() {
        fts_statement.execute(rusqlite::params![
            task.id.to_string(),
            task.title,
            task.notes.as_deref().unwrap_or_default(),
        ])?;
        task_statement.execute(rusqlite::params![
            task.id.to_string(),
            task.project.to_string(),
            task.title,
            task.notes,
            task.status.as_str(),
            task.due.map(|date| date.to_string()),
            task.priority.map(Priority::as_str),
            task.assignee.map(|id| id.to_string()),
            to_i64(task.created, "created")?,
            task.started
                .map(|value| to_i64(value, "started"))
                .transpose()?,
            task.completed
                .map(|value| to_i64(value, "completed"))
                .transpose()?,
            task.explicit_position,
            task.recurrence
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            task.occurrence_created.map(|id| id.to_string()),
            task.number,
            view.creator(task.id).map(|id| id.to_string()),
        ])?;
    }

    let mut former_statement = connection
        .prepare("INSERT INTO former_names (entity_kind, entity_id, value) VALUES (?1, ?2, ?3)")?;
    for (project, keys) in &view.former_keys {
        for key in keys {
            former_statement.execute(rusqlite::params!["project", project.to_string(), key])?;
        }
    }
    for (task, numbers) in &view.former_numbers {
        for number in numbers {
            former_statement.execute(rusqlite::params![
                "task",
                task.to_string(),
                number.to_string()
            ])?;
        }
    }

    let mut label_statement = connection.prepare(
        "INSERT INTO task_labels (task_id, label, present, register_json) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ((task, label), register) in &view.labels {
        label_statement.execute(rusqlite::params![
            task.to_string(),
            label,
            register.is_present(),
            serde_json::to_string(register)?,
        ])?;
    }

    let mut dependency_statement = connection.prepare(
        "INSERT INTO task_deps (task_id, blocker_id, present, register_json) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ((task, blocker), register) in &view.dependencies {
        dependency_statement.execute(rusqlite::params![
            task.to_string(),
            blocker.to_string(),
            register.is_present(),
            serde_json::to_string(register)?,
        ])?;
    }

    let mut meta_statement = connection.prepare(
        "INSERT INTO field_meta (entity_kind, entity_id, field, meta_json) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ((project, field), meta) in &view.project_meta {
        meta_statement.execute(rusqlite::params![
            "project",
            project.to_string(),
            serde_json::to_string(field)?,
            serde_json::to_string(meta)?,
        ])?;
    }
    for ((task, field), meta) in &view.task_meta {
        meta_statement.execute(rusqlite::params![
            "task",
            task.to_string(),
            serde_json::to_string(field)?,
            serde_json::to_string(meta)?,
        ])?;
    }
    insert_people(connection, view)
}

fn insert_people(connection: &Connection, view: &View) -> Result<(), Error> {
    let mut person_statement = connection.prepare(
        "INSERT INTO people
            (project, person, name, has_left, invited_account, invited, accepted, removed)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for person in view.people.values() {
        person_statement.execute(rusqlite::params![
            person.project.to_string(),
            person.id.to_string(),
            person.name,
            person.left,
            person
                .invited
                .map(|invited| invited.account.as_bytes().to_vec()),
            person
                .invited
                .map(|invited| serde_json::to_string(&invited.stamp))
                .transpose()?,
            person
                .accepted
                .map(|stamp| serde_json::to_string(&stamp))
                .transpose()?,
            person.removed,
        ])?;
    }
    let mut meta_statement = connection.prepare(
        "INSERT INTO person_meta (project, person, field, meta_json) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ((project, person, field), meta) in &view.person_meta {
        meta_statement.execute(rusqlite::params![
            project.to_string(),
            person.to_string(),
            serde_json::to_string(field)?,
            serde_json::to_string(meta)?,
        ])?;
    }
    Ok(())
}

pub(crate) fn load_view(connection: &Connection, include_meta: bool) -> Result<View, Error> {
    let (tasks, creators) = load_tasks(connection)?;
    let mut view = View {
        projects: load_projects(connection)?,
        tasks,
        creators,
        people: load_people(connection)?,
        ..View::default()
    };
    let mut statement = connection
        .prepare("SELECT task_id, label, register_json FROM task_labels ORDER BY task_id, label")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (task, label, register) = row?;
        let task = TaskId::from(Uuid::parse_str(&task)?);
        let register: LabelRegister = serde_json::from_str(&register)?;
        if register.is_present()
            && let Some(task_view) = view.tasks.get_mut(&task)
        {
            task_view.labels.insert(label.clone());
        }
        view.labels.insert((task, label), register);
    }
    let mut dependency_statement = connection.prepare(
        "SELECT task_id, blocker_id, register_json FROM task_deps ORDER BY task_id, blocker_id",
    )?;
    let dependency_rows = dependency_statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in dependency_rows {
        let (task, blocker, register) = row?;
        view.dependencies.insert(
            (
                TaskId::from(Uuid::parse_str(&task)?),
                TaskId::from(Uuid::parse_str(&blocker)?),
            ),
            serde_json::from_str::<DependencyRegister>(&register)?,
        );
    }
    load_former_names(connection, &mut view)?;
    if include_meta {
        load_meta(connection, &mut view)?;
        load_person_meta(connection, &mut view)?;
    }
    Ok(view)
}

fn load_people(connection: &Connection) -> Result<BTreeMap<(ProjectId, AccountId), Person>, Error> {
    let mut statement = connection.prepare(
        "SELECT project, person, name, has_left, invited_account, invited, accepted, removed
         FROM people",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, bool>(3)?,
            row.get::<_, Option<Vec<u8>>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, bool>(7)?,
        ))
    })?;
    rows.map(|row| {
        let (project, id, name, left, account, invited, accepted, removed) = row?;
        let project = ProjectId::from(Uuid::parse_str(&project)?);
        let id = AccountId::from(Uuid::parse_str(&id)?);
        let invited = match (account, invited) {
            (Some(account), Some(stamp)) => Some(Invitation {
                account: SyncAccountId::from_bytes(
                    account
                        .try_into()
                        .map_err(|_| Error::InvalidViewValue("invited account"))?,
                ),
                stamp: serde_json::from_str(&stamp)?,
            }),
            (None, None) => None,
            _ => return Err(Error::InvalidViewValue("invitation")),
        };
        let accepted = accepted
            .map(|stamp| serde_json::from_str::<Stamp>(&stamp))
            .transpose()?;
        Ok((
            (project, id),
            Person {
                project,
                id,
                name,
                left,
                removed,
                invited,
                accepted,
            },
        ))
    })
    .collect()
}

fn load_person_meta(connection: &Connection, view: &mut View) -> Result<(), Error> {
    let mut statement =
        connection.prepare("SELECT project, person, field, meta_json FROM person_meta")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (project, person, field, meta) = row?;
        view.person_meta.insert(
            (
                ProjectId::from(Uuid::parse_str(&project)?),
                AccountId::from(Uuid::parse_str(&person)?),
                serde_json::from_str::<PersonField>(&field)?,
            ),
            serde_json::from_str(&meta)?,
        );
    }
    Ok(())
}

fn load_projects(connection: &Connection) -> Result<BTreeMap<ProjectId, Project>, Error> {
    let mut statement =
        connection.prepare("SELECT id, name, owner, ranking, archived, key FROM projects")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, bool>(4)?,
            row.get::<_, Option<String>>(5)?,
        ))
    })?;
    rows.map(|row| {
        let (id, name, owner, ranking, archived, key) = row?;
        let id = ProjectId::from(Uuid::parse_str(&id)?);
        let ranking = match ranking.as_str() {
            "computed" => RankingMode::Computed,
            "explicit" => RankingMode::Explicit,
            _ => return Err(Error::InvalidViewValue("ranking")),
        };
        Ok((
            id,
            Project {
                key,
                id,
                name,
                owner: AccountId::from(Uuid::parse_str(&owner)?),
                ranking,
                archived,
            },
        ))
    })
    .collect()
}

type TasksAndCreators = (BTreeMap<TaskId, Task>, BTreeMap<TaskId, AccountId>);

fn load_tasks(connection: &Connection) -> Result<TasksAndCreators, Error> {
    let mut statement = connection.prepare(
        "SELECT id, project, title, notes, status, due, priority, assignee, created,
                started, completed, explicit_position, recurrence, occurrence_created, number,
                creator FROM tasks",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, i64>(8)?,
            row.get::<_, Option<i64>>(9)?,
            row.get::<_, Option<i64>>(10)?,
            row.get::<_, Option<String>>(11)?,
            row.get::<_, Option<String>>(12)?,
            row.get::<_, Option<String>>(13)?,
            row.get::<_, Option<u32>>(14)?,
            row.get::<_, Option<String>>(15)?,
        ))
    })?;
    let rows = rows.map(|row| {
        let (
            id,
            project,
            title,
            notes,
            status,
            due,
            priority,
            assignee,
            created,
            started,
            completed,
            explicit_position,
            recurrence,
            occurrence_created,
            number,
            creator,
        ) = row?;
        let id = TaskId::from(Uuid::parse_str(&id)?);
        let status = match status.as_str() {
            "pending" => TaskStatus::Pending,
            "active" => TaskStatus::Active,
            "waiting" => TaskStatus::Waiting,
            "done" => TaskStatus::Done,
            "cancelled" => TaskStatus::Cancelled,
            _ => return Err(Error::InvalidViewValue("status")),
        };
        Ok((
            id,
            Task {
                number,
                id,
                project: ProjectId::from(Uuid::parse_str(&project)?),
                title,
                notes,
                status,
                due: due.map(|date| parse_due_date(&date)).transpose()?,
                priority: priority.map(|value| value.parse()).transpose()?,
                assignee: assignee
                    .map(|id| {
                        Uuid::parse_str(&id)
                            .map(AccountId::from)
                            .map_err(Error::from)
                    })
                    .transpose()?,
                created: to_u64(created, "created")?,
                started: started.map(|value| to_u64(value, "started")).transpose()?,
                completed: completed
                    .map(|value| to_u64(value, "completed"))
                    .transpose()?,
                explicit_position,
                recurrence: recurrence
                    .map(|rule| serde_json::from_str(&rule))
                    .transpose()?,
                occurrence_created: occurrence_created
                    .map(|id| Uuid::parse_str(&id).map(TaskId::from))
                    .transpose()?,
                labels: Default::default(),
            },
            creator
                .map(|id| Uuid::parse_str(&id).map(AccountId::from))
                .transpose()?,
        ))
    });
    let mut tasks = BTreeMap::new();
    let mut creators = BTreeMap::new();
    for row in rows {
        let (id, task, creator) = row?;
        tasks.insert(id, task);
        creators.extend(creator.map(|creator| (id, creator)));
    }
    Ok((tasks, creators))
}

fn load_meta(connection: &Connection, view: &mut View) -> Result<(), Error> {
    let mut statement = connection.prepare(
        "SELECT entity_kind, entity_id, field, meta_json FROM field_meta ORDER BY entity_kind, entity_id, field",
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
        let meta: FieldMeta = serde_json::from_str(&meta)?;
        match kind.as_str() {
            "project" => {
                view.project_meta.insert(
                    (
                        ProjectId::from(Uuid::parse_str(&id)?),
                        serde_json::from_str::<ProjectField>(&field)?,
                    ),
                    meta,
                );
            }
            "task" => {
                view.task_meta.insert(
                    (
                        TaskId::from(Uuid::parse_str(&id)?),
                        serde_json::from_str::<TaskField>(&field)?,
                    ),
                    meta,
                );
            }
            _ => return Err(Error::InvalidViewValue("entity_kind")),
        }
    }
    Ok(())
}

fn load_former_names(connection: &Connection, view: &mut View) -> Result<(), Error> {
    let mut statement =
        connection.prepare("SELECT entity_kind, entity_id, value FROM former_names")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id = Uuid::parse_str(&row.get::<_, String>(1)?)?;
        let value = row.get::<_, String>(2)?;
        match row.get::<_, String>(0)?.as_str() {
            "project" => {
                view.former_keys
                    .entry(ProjectId::from(id))
                    .or_default()
                    .insert(value);
            }
            "task" => {
                let number = value
                    .parse()
                    .map_err(|_| Error::InvalidViewValue("former number"))?;
                view.former_numbers
                    .entry(TaskId::from(id))
                    .or_default()
                    .insert(number);
            }
            _ => return Err(Error::InvalidViewValue("entity_kind")),
        }
    }
    Ok(())
}

fn to_u64(value: i64, field: &'static str) -> Result<u64, Error> {
    u64::try_from(value).map_err(|_| Error::ValueOutOfRange(field))
}

pub(super) const FTS_SCHEMA: &str =
    "CREATE VIRTUAL TABLE task_fts USING fts5(id UNINDEXED, title, notes);";

pub(super) const RECURRENCE_SCHEMA: &str = "ALTER TABLE tasks ADD COLUMN recurrence TEXT;";

pub(super) const OCCURRENCE_SCHEMA: &str = "ALTER TABLE tasks ADD COLUMN occurrence_created TEXT;";

pub(super) const DEPENDENCY_SCHEMA: &str = r#"
CREATE TABLE task_deps (
    task_id TEXT NOT NULL,
    blocker_id TEXT NOT NULL,
    present INTEGER NOT NULL,
    register_json TEXT NOT NULL,
    PRIMARY KEY (task_id, blocker_id)
);
CREATE INDEX task_deps_task ON task_deps (task_id, present);
"#;

pub(super) const NAMES_SCHEMA: &str = r#"
ALTER TABLE projects ADD COLUMN key TEXT;
ALTER TABLE tasks ADD COLUMN number INTEGER;
CREATE TABLE former_names (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (entity_kind, entity_id, value)
);
"#;

pub(super) const ENTITY_SCHEMA: &str = r#"
CREATE TABLE op_entities (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    op_id TEXT NOT NULL REFERENCES ops(id),
    PRIMARY KEY (entity_kind, entity_id, op_id)
) WITHOUT ROWID;
"#;

/// What each project's ops say about people (sharing design §6.7). A view
/// table: the fold writes it with the project, and a rebuild recreates it.
pub(super) const PEOPLE_SCHEMA: &str = r#"
CREATE TABLE people (
    project TEXT NOT NULL,
    person TEXT NOT NULL,
    name TEXT,
    has_left INTEGER NOT NULL CHECK (has_left IN (0, 1)),
    invited_account BLOB CHECK (length(invited_account) = 32),
    invited TEXT,
    accepted TEXT,
    CHECK ((invited_account IS NULL) = (invited IS NULL)),
    PRIMARY KEY (project, person)
) WITHOUT ROWID;
CREATE TABLE person_meta (
    project TEXT NOT NULL,
    person TEXT NOT NULL,
    field TEXT NOT NULL,
    meta_json TEXT NOT NULL,
    PRIMARY KEY (project, person, field)
) WITHOUT ROWID;
"#;

/// Whether a `member.remove` shows the person as removed (version 23).
pub(super) const PEOPLE_REMOVED_SCHEMA: &str =
    "ALTER TABLE people ADD COLUMN removed INTEGER NOT NULL DEFAULT 0 CHECK (removed IN (0, 1));";

/// Each task's creator (version 27): derived by the fold, so a view column.
pub(super) const TASK_CREATOR_SCHEMA: &str = "ALTER TABLE tasks ADD COLUMN creator TEXT;";

pub(super) const VIEW_SCHEMA: &str = r#"
CREATE TABLE projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    owner TEXT NOT NULL,
    ranking TEXT NOT NULL,
    archived INTEGER NOT NULL
);
CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    project TEXT NOT NULL,
    title TEXT NOT NULL,
    notes TEXT,
    status TEXT NOT NULL,
    due TEXT,
    priority TEXT,
    assignee TEXT,
    created INTEGER NOT NULL,
    started INTEGER,
    completed INTEGER,
    explicit_position TEXT
);
CREATE INDEX tasks_project ON tasks (project);
CREATE INDEX tasks_status ON tasks (status);
CREATE INDEX tasks_due ON tasks (due);
CREATE INDEX tasks_priority ON tasks (priority);
CREATE TABLE task_labels (
    task_id TEXT NOT NULL,
    label TEXT NOT NULL,
    present INTEGER NOT NULL,
    register_json TEXT NOT NULL,
    PRIMARY KEY (task_id, label)
);
CREATE INDEX task_labels_present ON task_labels (label, present);
CREATE TABLE field_meta (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    field TEXT NOT NULL,
    meta_json TEXT NOT NULL,
    PRIMARY KEY (entity_kind, entity_id, field)
);
"#;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;
    use tracker_core::{
        AccountId, ActorId, Dependency, DeviceId, Hlc, Op, OpId, OpKind, OpMeta, ProjectCreate,
        ProjectId, RecurrenceRule, TaskCreate, TaskId, TaskPatch, TaskSet, add_dependency,
        add_project, add_task, encode_body, fold, set_task_fields,
    };

    use crate::{Origin, Store};

    #[test]
    fn materialized_view_equals_the_fold() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut store =
            Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
        let project = ProjectId::from_bytes([1; 16]);
        let task = TaskId::from_bytes([2; 16]);
        let owner = AccountId::from_bytes([3; 16]);
        let meta = |id: u8| {
            let device = DeviceId::from_bytes([4; 16]);
            OpMeta {
                id: OpId::from_bytes([id; 16]),
                device,
                actor: ActorId::from_bytes([3; 16]),
                hlc: Hlc::new(u64::from(id), 0, device),
            }
        };

        let create_project = add_project(
            &store.load_view().expect("empty view"),
            project,
            "Inbox".to_owned(),
            owner,
            meta(1),
        )
        .expect("project command");
        store
            .append_op(&create_project, Origin::Local, 1)
            .expect("append project");
        store.apply_op(&create_project).expect("apply project");
        let create_task = add_task(
            &store.load_view().expect("project view"),
            tracker_core::AddTask {
                project,
                task,
                title: "Test".to_owned(),
                notes: None,
                due: None,
                priority: None,
                labels: BTreeSet::from(["work".to_owned()]),
                assignee: None,
                created: 2,
                recurrence: Some(RecurrenceRule::Daily),
            },
            meta(2),
        )
        .expect("task command");
        store
            .append_op(&create_task, Origin::Local, 2)
            .expect("append task");
        store.apply_op(&create_task).expect("apply task");
        let set = set_task_fields(
            &store.load_view().expect("task view"),
            task,
            TaskPatch {
                title: Some("Changed".to_owned()),
                ..TaskPatch::default()
            },
            meta(3),
        )
        .expect("patch command");
        store.append_op(&set, Origin::Local, 3).expect("append set");
        store.apply_op(&set).expect("apply set");
        let second = add_task(
            &store.load_view().expect("task view"),
            tracker_core::AddTask {
                project,
                task: TaskId::from_bytes([3; 16]),
                title: "Blocker".to_owned(),
                notes: None,
                due: None,
                priority: None,
                labels: BTreeSet::new(),
                assignee: None,
                created: 4,
                recurrence: None,
            },
            meta(4),
        )
        .expect("second task command");
        store
            .append_op(&second, Origin::Local, 4)
            .expect("append second");
        store.apply_op(&second).expect("apply second");
        let dependency = add_dependency(
            &store.load_view().expect("tasks view"),
            task,
            TaskId::from_bytes([3; 16]),
            meta(5),
        )
        .expect("dependency command");
        store
            .append_op(&dependency, Origin::Local, 5)
            .expect("append dependency");
        store.apply_op(&dependency).expect("apply dependency");
        let concurrent_meta = meta(6);
        let concurrent = Op {
            id: concurrent_meta.id,
            device: concurrent_meta.device,
            actor: concurrent_meta.actor,
            hlc: concurrent_meta.hlc,
            project,
            kind: OpKind::DepAdd,
            kind_ver: 1,
            body: encode_body(&Dependency {
                task: TaskId::from_bytes([3; 16]),
                blocker: task,
            })
            .expect("concurrent dependency should encode"),
        };
        store
            .commit_local(&concurrent, 6)
            .expect("concurrent dependency should commit");

        let actual = store.load_view().expect("materialized view should load");
        let expected =
            fold(&store.all_ops().expect("ops should load")).expect("fold should succeed");
        assert_eq!(actual, expected);
        assert_eq!(actual.tasks[&task].recurrence, Some(RecurrenceRule::Daily));
        assert!(
            actual.dependencies[&(TaskId::from_bytes([3; 16]), task)].is_dropped(),
            "dropped marker should survive the store round trip"
        );
        let task_count: i64 = store
            .connection()
            .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))
            .expect("task count");
        assert_eq!(task_count, 2);
    }

    proptest! {
            #![proptest_config(ProptestConfig::with_cases(8))]
            #[test]
            fn rebuild_matches_incremental_state_for_random_ops(titles in prop::collection::vec("[a-z]{1,12}", 0..12)) {
                let temp = tempfile::tempdir().expect("temp directory");
                let mut store = Store::open(temp.path().join("tracker.sqlite3")).expect("store should open");
                let project = ProjectId::from_bytes([1; 16]);
                let task = TaskId::from_bytes([2; 16]);
                let device = DeviceId::from_bytes([4; 16]);
                let make_op = |index: u8, kind, body: Vec<u8>| Op {
                    id: OpId::from_bytes([index; 16]),
                    device,
                    actor: ActorId::from_bytes([3; 16]),
                    hlc: Hlc::new(u64::from(index), 0, device),
                    project,
                    kind,
                    kind_ver: 1,
                    body,
                };
                let mut ops = vec![
                    make_op(1, OpKind::ProjectCreate, encode_body(&ProjectCreate {
    key: None,
                        name: "Inbox".to_owned(),
                        owner: AccountId::from_bytes([3; 16]),
                    }).expect("project should encode")),
                    make_op(2, OpKind::TaskCreate, encode_body(&TaskCreate {
    number: None,
                        task,
                        title: "Initial".to_owned(),
                        notes: None,
                        status: tracker_core::TaskStatus::Pending,
                        due: None,
                        priority: None,
                        labels: BTreeSet::new(),
                        assignee: None,
                        created: 2,
                        started: None,
                        completed: None,
                        explicit_position: None,
                        recurrence: None,
                    }).expect("task should encode")),
                ];
                for (index, title) in titles.into_iter().enumerate() {
                    let mut set = TaskSet::new(task);
                    set.title = Some(title);
                    ops.push(make_op(index as u8 + 3, OpKind::TaskSet, encode_body(&set).expect("set should encode")));
                }
                for op in &ops {
                    store.commit_local(op, 100).expect("local commit should succeed");
                }
                let incremental = store.load_view().expect("incremental view should load");
                let expected = fold(&ops).expect("random op set should fold");
                assert_eq!(incremental, expected);

                store.connection().execute("DELETE FROM field_meta", []).expect("damage field metadata");
                store.rebuild().expect("rebuild should succeed");
                assert_eq!(store.load_view().expect("rebuilt view should load"), expected);
            }
        }
}
