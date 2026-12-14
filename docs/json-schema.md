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

Task results use `kind: "task"`; list, find, and next results use `kind: "tasks"`. Project results use `kind: "project"`. Ranked tasks include `score` and the same `factors` whose contributions sum to that score. When a ranked task is blocked, `blocked_by` contains each open blocker's full `id` and `title`. JSON contains full IDs, never display prefixes.

Completion scripts and export documents have their own output formats and are not wrapped in this command envelope.

## Export documents

[`export-schema.json`](export-schema.json) describes `tracker export --format state` and `--format log`. Export documents also use `schema_version: 1` and have a top-level `format` of `state` or `log`.

State exports contain current projects and tasks. Log exports contain operations with their CBOR body represented as a byte array, plus `received_at` and `origin`. Both import into an empty store with `tracker import <path>`; an exact repeated import is a no-op.
