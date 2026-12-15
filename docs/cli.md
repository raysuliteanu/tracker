# CLI reference

Run `tracker help` or `tracker <command> --help` for the complete argument list.

## Commands

- Capture and change: `add`, `done`, `start`, `wait`, `cancel`, `reopen`, `edit`.
- Dependencies: `dep add <task> <blocker>`, `dep list <task>`, `dep remove <task> <blocker>`.
- Read: `next`, `next --explain`, `list`, `find <text> [--project <name-or-id>]`, `view <task-id-prefix>`. `view` shows full task details, including notes, project name, recurrence, timestamps, dependencies, and open blockers. Blocked tasks remain in `next`, below unblocked tasks, and show their open blockers by name.
- Projects: `project add`, `project rename`, `project archive`, `project ranking`.
- Data: `export --format state|log`, `import <path>`, `admin rebuild`.
- Configuration: `config show`, `config get`, `config set`, `config edit`, `config path`.
- Version: `version`.

Set `default_project` with `tracker config set default_project <name-or-uuid>` to capture subsequent `add` commands there without `--project`. The human-readable project name is stored in `config.toml`; UUID values are accepted and normalized to names. The fallback is Inbox.
- Shells: `completions bash|zsh|fish`.

Commands do not prompt. Notes and configuration open `$EDITOR` only when explicitly requested with `--edit-notes` or `config edit`.

## Recurrence

Set recurrence on `add` or `edit` with `--recur <rule>`:

- `daily`
- `weekly:mon,wed,fri` using any of `mon`, `tue`, `wed`, `thu`, `fri`, `sat`, `sun`
- `monthly:31` using a day from 1 to 31; shorter months clamp to their last day
- `every:3` for every N days

Use `tracker edit <task> --clear-recur` to remove a rule. Completing a recurring task creates its next pending occurrence strictly after the completion date and records the child ID in the parent's `occurrence_created` field.

State exports include active and dropped dependencies and recurrence links. Log exports retain the original operations for both features.

## Output and exit codes

Data is written to stdout. Warnings are written to stderr. `--json` stdout remains valid JSON when warnings are present. Completing a blocked task succeeds and warns with the names of its open blockers.

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Other error |
| 2 | Usage or invalid input |
| 3 | Task or project not found |
| 4 | Conflict, including an invalid status transition or ambiguous ID |
| 5 | Reserved for sync failure in M2 |

Task IDs are shortest unique hexadecimal prefixes of at least four characters. JSON always contains full UUIDs.

See [JSON schema](json-schema.md) and [data paths](data-paths.md).
