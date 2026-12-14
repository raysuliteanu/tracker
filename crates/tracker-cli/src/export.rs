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
        "allOf": [
            {
                "if": {"properties": {"format": {"const": "state"}}},
                "then": {
                    "required": ["projects", "tasks", "dependencies"],
                    "properties": {
                        "projects": {"type": "array"},
                        "tasks": {"type": "array"},
                        "dependencies": {"type": "array"}
                    }
                }
            },
            {
                "if": {"properties": {"format": {"const": "log"}}},
                "then": {
                    "required": ["ops"],
                    "properties": {"ops": {"type": "array"}}
                }
            }
        ]
    })
}
