# CLI reference

Run `tracker help` or `tracker <command> --help` for the complete argument list.

## Commands

- Capture and change: `add`, `done`, `start`, `wait`, `cancel`, `reopen`, `edit`.
- Read: `next`, `next --explain`, `list`, `find <text> [--project <name-or-id>]`. Blocked tasks remain in `next`, below unblocked tasks, and show their open blockers by name.
- Projects: `project add`, `project rename`, `project archive`, `project ranking`.
- Data: `export --format state|log`, `import <path>`, `admin rebuild`.
- Configuration: `config show`, `config get`, `config set`, `config edit`, `config path`.
- Version: `version`.

Set `default_project` with `tracker config set default_project <name-or-uuid>` to capture subsequent `add` commands there without `--project`. The human-readable project name is stored in `config.toml`; UUID values are accepted and normalized to names. The fallback is Inbox.
- Shells: `completions bash|zsh|fish`.

Commands do not prompt. Notes and configuration open `$EDITOR` only when explicitly requested with `--edit-notes` or `config edit`.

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
