# CLI reference

Run `tracker help` or `tracker <command> --help` for the complete argument list.

## Commands

- Capture and change: `add`, `done`, `start`, `wait`, `cancel`, `reopen`, `edit`.
- Move: `move <task> --project <target>` or `move --all-from <project> --project <target>`. See [Moving tasks](#moving-tasks).
- Dependencies: `dep add <task> <blocker>`, `dep list <task>`, `dep remove <task> <blocker>`.
- Read: `next`, `next --explain`, `list [--sort created|due|priority|title] [--reverse]`, `find <text> [--project <name-or-id>]`, `view <task>`. `view` shows full task details, including notes, project name, recurrence, timestamps, dependencies, and open blockers. `list` shows the oldest tasks first by default. Tasks without a due date or priority come last when sorting by that field, in both directions. Blocked tasks remain in `next`, below unblocked tasks, and show their open blockers by name.
- Projects: `project add <name> [--key <key>]`, `project key <project> <key>`, `project rename`, `project archive`, `project ranking`.
- Data: `export --format state|log`, `import <path>`, `admin rebuild`.
- Configuration: `config show`, `config get`, `config set`, `config edit`, `config path`.
- Version: `version`.

Set `default_project` with `tracker config set default_project <name-or-uuid>` to capture subsequent `add` commands there without `--project`. The human-readable project name is stored in `config.toml`; UUID values are accepted and normalized to names. The fallback is Inbox.

`sync_poll_seconds` sets how often the sync daemon syncs when nothing else wakes it: a whole number of seconds from 15 to 86400, default 300. `config get` and `config show` report the effective value.
- Shells: `completions bash|zsh|fish`.

Commands do not prompt. Notes and configuration open `$EDITOR` only when explicitly requested with `--edit-notes` or `config edit`. `add` and `edit` accept `--notes` values that start with a hyphen, such as `--notes "- first item"`.

## Task names

Tasks are shown as `<project key>-<number>`, for example `TRK-12`. Any command that takes a task accepts its name in any letter case, or any unambiguous prefix of its ID. `view` shows both. Options that take a project accept its name, key or full ID.

A key has 1 to 10 letters or digits and starts with a letter. `project add` derives one from the project name unless you pass `--key`, and prints it. `project key` changes it; names with the old key still work, and no other project can take it.

A number is never reused. If two devices give out the same number before they sync, both tasks keep it and are shown with part of their ID, such as `TRK-12.5c`. The plain name `TRK-12` then exits with code 4 and lists the choices, so a script never changes the wrong task.

After an upgrade from a version without names, the first command that changes something names all existing projects and tasks, in creation order. Until then, tasks are shown by ID prefix.

## Moving tasks

`tracker move` copies open tasks to another project and cancels the originals. Each copy keeps its title, notes, due date, priority, labels, recurrence, status, and created and started times. It gets a new ID, which the command prints, and loses its explicit position. `tracker view` on the original shows where it went.

`--all-from` moves every open task of a project and keeps the dependencies between them. A dependency on an open task that stays behind is dropped, and the command names it in a warning. If a reopened recurring task already has a successor, its copy does not repeat.

Moving a done or cancelled task, moving to an archived project, or repeating a move exits with code 4. Moving a task to its own project exits with code 2.

## Recurrence

Set recurrence on `add` or `edit` with `--recur <rule>`:

- `daily`
- `weekly:mon,wed,fri` using any of `mon`, `tue`, `wed`, `thu`, `fri`, `sat`, `sun`
- `monthly:31` using a day from 1 to 31; shorter months clamp to their last day
- `every:3` for every N days

Use `tracker edit <task> --clear-recur` to remove a rule. Completing a recurring task creates its next pending occurrence, due strictly after both the completion date and the task's own due date, and records the child ID in the parent's `occurrence_created` field.

State exports include active and dropped dependencies and recurrence links. Log exports retain the original operations for both features.

## Output and exit codes

Data is written to stdout. Warnings are written to stderr. `import` and `admin rebuild` warn about operations that were kept but skipped because their kind, version or body is not usable. `--json` stdout remains valid JSON when warnings are present. Completing a blocked task succeeds and warns with the names of its open blockers.

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Other error |
| 2 | Usage or invalid input |
| 3 | Task or project not found |
| 4 | Conflict, including an invalid status transition or ambiguous ID |
| 5 | Reserved for sync failure in M2 |

ID prefixes are shortest unique hexadecimal prefixes of at least four characters. JSON always contains full UUIDs, and the task's `name`.

See [JSON schema](json-schema.md) and [data paths](data-paths.md).
