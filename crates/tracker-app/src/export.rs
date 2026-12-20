//! The export formats `tracker export` writes and `tracker import` reads: the
//! state (projects, tasks, dependencies) or the full op log. `tracker-cli`'s
//! build script also compiles this file to generate the export JSON schema,
//! so it depends only on crates the build script has.

use serde::{Deserialize, Serialize};
use tracker_core::{Op, Project, Task, TaskId, View};
use tracker_store::StoredOp;

pub const EXPORT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "snake_case")]
pub enum ExportDocument {
    State {
        schema_version: u32,
        projects: Vec<Project>,
        tasks: Vec<Task>,
        #[serde(default)]
        dependencies: Vec<StateDependency>,
    },
    Log {
        schema_version: u32,
        ops: Vec<LogOp>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StateDependency {
    pub task: TaskId,
    pub blocker: TaskId,
    pub dropped: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogOp {
    #[serde(flatten)]
    pub op: Op,
    pub received_at: u64,
    pub origin: String,
}

impl ExportDocument {
    pub fn state(view: &View) -> Self {
        Self::State {
            schema_version: EXPORT_SCHEMA_VERSION,
            projects: view.projects.values().cloned().collect(),
            tasks: view.tasks.values().cloned().collect(),
            dependencies: view
                .dependencies
                .iter()
                .filter(|(_, register)| register.is_present() || register.is_dropped())
                .map(|((task, blocker), register)| StateDependency {
                    task: *task,
                    blocker: *blocker,
                    dropped: register.is_dropped(),
                })
                .collect(),
        }
    }

    pub fn log(ops: &[StoredOp]) -> Self {
        Self::Log {
            schema_version: EXPORT_SCHEMA_VERSION,
            ops: ops
                .iter()
                .map(|stored| LogOp {
                    op: stored.op.clone(),
                    received_at: stored.received_at,
                    origin: stored.origin.as_str().to_owned(),
                })
                .collect(),
        }
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        let version = match self {
            Self::State { schema_version, .. } | Self::Log { schema_version, .. } => schema_version,
        };
        if *version != EXPORT_SCHEMA_VERSION {
            anyhow::bail!("unsupported export schema version {version}");
        }
        Ok(())
    }
}

pub fn export_schema() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Tracker export format v1",
        "type": "object",
        "required": ["format", "schema_version"],
        "properties": {
            "format": {"enum": ["state", "log"]},
            "schema_version": {"const": EXPORT_SCHEMA_VERSION}
        },
        "$defs": item_definitions(),
        "allOf": [
            {
                "if": {"properties": {"format": {"const": "state"}}},
                "then": {
                    "required": ["projects", "tasks", "dependencies"],
                    "properties": {
                        "projects": {"type": "array", "items": {"$ref": "#/$defs/project"}},
                        "tasks": {"type": "array", "items": {"$ref": "#/$defs/task"}},
                        "dependencies": {"type": "array", "items": {"$ref": "#/$defs/dependency"}}
                    }
                }
            },
            {
                "if": {"properties": {"format": {"const": "log"}}},
                "then": {
                    "required": ["ops"],
                    "properties": {"ops": {"type": "array", "items": {"$ref": "#/$defs/op"}}}
                }
            }
        ]
    })
}

/// Schemas for the items of an export. Items allow no other fields, so the
/// export test notices when a type changes and this does not.
fn item_definitions() -> serde_json::Value {
    let uuid = serde_json::json!({
        "type": "string",
        "pattern": "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
    });
    let millis = serde_json::json!({"type": "integer", "minimum": 0, "description": "Unix time in milliseconds, UTC"});
    let nullable =
        |schema: &serde_json::Value| serde_json::json!({"anyOf": [schema, {"type": "null"}]});
    let weekday = serde_json::json!({"enum": ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]});
    serde_json::json!({
        "project": {
            "type": "object",
            "additionalProperties": false,
            "required": ["id", "name", "owner", "ranking", "archived"],
            "properties": {
                "id": uuid,
                "name": {"type": "string"},
                "owner": uuid,
                "ranking": {"enum": ["computed", "explicit"]},
                "archived": {"type": "boolean"},
                "key": {"type": "string", "description": "The prefix of the project's task names, such as TRK; absent until assigned"}
            }
        },
        "task": {
            "type": "object",
            "additionalProperties": false,
            "required": [
                "id", "project", "title", "notes", "status", "due", "priority", "labels",
                "assignee", "created", "started", "completed", "explicit_position",
                "recurrence", "occurrence_created"
            ],
            "properties": {
                "id": uuid,
                "project": uuid,
                "title": {"type": "string"},
                "notes": nullable(&serde_json::json!({"type": "string"})),
                "status": {"enum": ["pending", "active", "waiting", "done", "cancelled"]},
                "due": nullable(&serde_json::json!({"type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$"})),
                "priority": nullable(&serde_json::json!({"enum": ["low", "medium", "high"]})),
                "labels": {"type": "array", "items": {"type": "string"}, "uniqueItems": true},
                "assignee": nullable(&uuid),
                "created": millis,
                "started": nullable(&millis),
                "completed": nullable(&millis),
                "explicit_position": nullable(&serde_json::json!({"type": "string"})),
                "recurrence": nullable(&serde_json::json!({"$ref": "#/$defs/recurrence"})),
                "occurrence_created": nullable(&uuid),
                "number": {"type": "integer", "minimum": 1, "description": "The task's number in its name, such as 12 in TRK-12; absent until assigned"}
            }
        },
        "recurrence": {
            "oneOf": [
                {"type": "object", "additionalProperties": false, "required": ["kind"], "properties": {"kind": {"const": "daily"}}},
                {"type": "object", "additionalProperties": false, "required": ["kind", "weekdays"], "properties": {"kind": {"const": "weekly"}, "weekdays": {"type": "array", "items": weekday, "minItems": 1}}},
                {"type": "object", "additionalProperties": false, "required": ["kind", "day"], "properties": {"kind": {"const": "monthly"}, "day": {"type": "integer", "minimum": 1, "maximum": 31}}},
                {"type": "object", "additionalProperties": false, "required": ["kind", "days"], "properties": {"kind": {"const": "every_n_days"}, "days": {"type": "integer", "minimum": 1}}}
            ]
        },
        "dependency": {
            "type": "object",
            "additionalProperties": false,
            "required": ["task", "blocker", "dropped"],
            "properties": {
                "task": uuid,
                "blocker": uuid,
                "dropped": {"type": "boolean", "description": "True when the dependency was dropped to resolve a cycle"}
            }
        },
        "op": {
            "type": "object",
            "additionalProperties": false,
            "required": ["id", "device", "actor", "hlc", "project", "kind", "kind_ver", "body", "received_at", "origin"],
            "properties": {
                "id": uuid,
                "device": uuid,
                "actor": uuid,
                "hlc": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["wall_ms", "counter", "device"],
                    "properties": {"wall_ms": millis, "counter": {"type": "integer", "minimum": 0}, "device": uuid}
                },
                "project": uuid,
                "kind": {"type": "string", "description": "Such as task.create; unknown kinds are kept"},
                "kind_ver": {"type": "integer", "minimum": 0},
                "body": {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 255}, "description": "The op's body, CBOR bytes"},
                "received_at": millis,
                "origin": {"enum": ["local", "remote"]}
            }
        }
    })
}
