# JSON schemas

Tracker has separate schemas for command output and export documents. Both are regenerated into this directory whenever `tracker-cli` builds; edit their Rust definitions rather than the generated JSON.

## Command output

[`json-schema.json`](json-schema.json) describes data-command output. Every document has `schema_version: 1` and a `result` object tagged by `kind`.

```json
{
  "schema_version": 1,
  "result": {
    "kind": "message",
    "data": { "message": "imported 3 operations" }
  }
}
```

Task results use `kind: "task"`; list, find, and next results use `kind: "tasks"`. Project results use `kind: "project"`. `project list` returns `kind: "projects"`: an array of projects with the same fields plus `default` (true for the project `add` uses without `--project`), `open_tasks` and `tasks` (in any status), in key order. Move results use `kind: "moved"` with an array of the new tasks; each has full task fields plus `from`, the original task's ID. `view` adds `moved_to`, an array of copy IDs, when a task was moved. `daemon status` returns `kind: "daemon_status"` with `running`, `pid` (null when not running) and `version`, the running daemon's version such as `0.1.0+3da64d5` (null when not running, or when the daemon is too old to report it); the other daemon commands return a message. `sync status` returns `kind: "sync_status"` with `state` (`never_enabled`, `enrolling`, `enabled` or `disabled`), `relay`, `last_success` (RFC 3339 or null), `last_error` (or null), and the counts `pending`, `quarantined` and `rejected`. `sync accept` returns a message. `sync devices` returns `kind: "devices"` with a `devices` array; each has the device's `id` and `current`, true for this device. `sync now` returns `kind: "synced"` with counts of ops `pushed`, `pulled`, `quarantined`, `rejected` and `too_large` (local changes larger than the relay accepts, which stay unsent). `sync enable` returns `kind: "sync_enabled"` with `relay`, `joined`, the new account's `phrase` (only when creating one) and `renamed_inbox` (only when joining renamed this device's Inbox). `labels` returns `kind: "labels"`: an array of `label` and `tasks`, the number of tasks in any status that have it, in label order. Dependency results use `kind: "dependencies"` with the full `task` ID and a `dependencies` array containing each blocker's full `id`, `title`, `status`, and `state` (`active` or `dropped to resolve a cycle`). Task JSON includes an optional `recurrence` object with a `kind` of `daily`, `weekly`, `monthly`, or `every_n_days`, and an optional `occurrence_created` full task ID linking a completed recurring parent to its successor. Ranked tasks include `score` and the same `factors` whose contributions sum to that score. When a ranked task is blocked, `blocked_by` contains each open blocker's full `id`, `title` and `assignee`. A task's `assignee` is the assigned person's ID, or null. `assign` and `unassign` return `kind: "tasks"` with the tasks named. JSON contains full IDs, never display prefixes. Tasks, dependencies and blockers also have a `name` such as `TRK-12`, which is null until the task has been numbered. Projects have a `key`.

Completion scripts and export documents have their own output formats and are not wrapped in this command envelope.

## Export documents

[`export-schema.json`](export-schema.json) describes `tracker export --format state` and `--format log`. Export documents also use `schema_version: 1` and have a top-level `format` of `state` or `log`.

State exports contain current projects and tasks. Log exports contain operations with their CBOR body represented as a byte array, plus `received_at` and `origin`. Both import into an empty store with `tracker import <path>`; an exact repeated import is a no-op.
