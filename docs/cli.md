# CLI reference

Run `tracker help` or `tracker <command> --help` for the complete argument list.

## Commands

- Capture and change: `add`, `done`, `start`, `wait`, `cancel`, `reopen`, `edit`. `start` on a task that is already active changes nothing, exits 0 with the usual output, and warns on stderr that the task has been active since its start time, since someone else may be working on it.
- Move: `move <task> --project <target>` or `move --all-from <project> --project <target>`. See [Moving tasks](#moving-tasks).
- Dependencies: `dep add <task> <blocker>`, `dep list <task>`, `dep remove <task> <blocker>`. `add <title> --deps <task>,<task>` (or `--deps` repeated) creates a task already blocked by those tasks; they must be in the same project, and if any is rejected nothing is added.
- Read: `next`, `next --explain`, `list [--sort created|due|priority|title] [--reverse]`, `find <text> [--project <name-or-id>] [--label <label>]`, `labels [--project <name-or-id>]`, `view <task>`. `view` shows full task details, including notes, project name, recurrence, timestamps, dependencies, and open blockers. Times shown to people, in `view`, warnings and `sync status`, are in the local time zone with its offset, such as `2026-12-18 16:57:50 -08:00`; `--json` output and storage stay in UTC. `labels` lists every label on the tasks, done ones included, with how many tasks have it, in label order. `list` shows the oldest tasks first by default. Tasks without a due date or priority come last when sorting by that field, in both directions. Blocked tasks remain in `next`, below unblocked tasks, and show their open blockers by name.
- Projects: `project list [--all]`, `project add <name> [--key <key>]`, `project key <project> <key>`, `project rename`, `project archive`, `project ranking`.
- Data: `export --format state|log`, `import <path>`, `admin rebuild`.
- Configuration: `config show`, `config get`, `config set`, `config edit`, `config path`.
- Sync: `sync enable --relay <https-origin> [--join | --resume] [--phrase-stdin] [--invite <code>] [--secret-store os|file]`, `sync now`, `sync status`, `sync accept`, `sync repair [--relay <https-origin>] [--invite <code>]`, `sync disable`, `sync devices`. See [Sync](#sync).
- Daemon: `daemon start|stop|status|restart|install`. See [Sync](#sync).
- Version: `version`.

Set `default_project` with `tracker config set default_project <name-or-uuid>` to capture subsequent `add` commands there without `--project`. `next`, `list`, `find` and `labels` also show only that project without `--project`; `--all-projects` shows every project. Without `default_project`, they show every project. The human-readable project name is stored in `config.toml`; UUID values are accepted and normalized to names. The fallback for `add` is Inbox. A default that no longer exists is an error naming it, until `--project` or `--all-projects` is given or the setting is changed.

`sync_poll_seconds` sets how often the sync daemon syncs when nothing else wakes it: a whole number of seconds from 15 to 86400, default 300. `config get` and `config show` report the effective value.
- Shells: `completions bash|zsh|fish`.

Commands limit the text they accept: a title has 1 to 200 characters on one line; notes at most 32 KiB; a label 1 to 50 characters on one line, without commas or leading or trailing whitespace, and at most 20 per task; a project name 1 to 100 characters on one line. These keep every task small enough to sync. Values stored before the limits, or received from another device, are kept, and any label can still be removed. A value over a limit fails with exit code 2 (invalid input).

Commands do not prompt. Notes and configuration open `$EDITOR` only when explicitly requested with `--edit-notes` or `config edit`. `add` and `edit` accept `--notes` values that start with a hyphen, such as `--notes "- first item"`.

## Task names

Tasks are shown as `<project key>-<number>`, for example `TRK-12`. Any command that takes a task accepts its name in any letter case, or any unambiguous prefix of its ID. `view` shows both. Options that take a project accept its name, key or full ID.

`project list` shows each project's key, name and open tasks (pending, active or waiting), one per line in key order, and marks the default project for `add` with `(default)`; `--all` includes archived projects, marked `[archived]`. A key has 2 to 10 letters or digits and starts with a letter ([ADR 0009](adr/0009-two-character-project-keys.md)); one-letter keys from older versions still work. `project add` derives one from the project name unless you pass `--key`, and prints it. `project key` changes it; names with the old key still work, and no other project can take it.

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

## Sync

The [sync guide](sync.md) explains setup, recovery and what the relay can see; this section is the command reference.

The `sync` and `daemon` commands come from the `sync` Cargo feature, which is on by default. A build with `--no-default-features` is local-only: it has neither the commands nor any network or encryption code.

`tracker sync enable --relay https://relay.example` creates a sync account: it prints the account's recovery phrase first, then enrolls this device and syncs once. The phrase is shown only then and never stored: write it down, because losing it and every enrolled device means the synced data cannot be recovered. `--invite <code>` passes an invite code to a relay that requires one. If enabling fails after the phrase was shown, for example because the relay cannot be reached, run `tracker sync enable --relay <origin> --resume` and enter that phrase; running it without `--resume` would make another account, so it is refused.

On another device, `tracker sync enable --relay https://relay.example --join` asks for the phrase with a hidden prompt, or reads one line from standard input with `--phrase-stdin` when there is no terminal. The device adopts the account's Inbox. If its own Inbox held tasks, it becomes an ordinary project named `Inbox (xxxx)`, and the command shows the `tracker move --all-from` command that empties it; an unused Inbox is archived. Once enrolled, the Inbox is found by its ID, and it cannot be archived.

`tracker sync now` syncs at once and reports how many changes it pushed and pulled, and any it held or could not apply. It exits with code 5 if the relay cannot be reached or the sync fails, and with code 2 if sync is not enabled.

`tracker sync disable` stops all network activity: no command or daemon contacts the relay while it is off. Local data, keys and pending changes are kept. Running `tracker sync enable --relay` with the same relay turns sync back on, without a phrase, and pushes what changed meanwhile; another relay is refused, since moving relays is `tracker sync repair`.

`tracker sync devices` lists the account's enrolled devices and marks this one. Each device's certificate is checked against the account key; an invalid one fails the command with code 5, since the relay is then not trustworthy.

`tracker sync status` shows whether sync is never enabled, enrolling, enabled or disabled, the relay, the last successful sync, the last error, and how many local changes are pending. It also counts quarantined changes (held because their device's clock is more than a day ahead) and rejected records (kept, but not applied). Being offline is not an error.

While sync is failing, every command prints one warning line to stderr naming the problem, until a sync succeeds; `--json` output on stdout is unaffected, and the command itself still runs. Being offline is not a failure until seven days have passed without a successful sync while changes are waiting. No command other than `sync enable`, `sync now` and `sync devices` contacts the network, so a slow or unreachable relay never slows a command down.

`tracker sync accept` applies quarantined changes on this device only. Until their time comes, a local edit that one of them would override is refused with code 4, and the device's clock does not move ahead with them.

`tracker daemon start` runs sync in the background: at start, right after any change to the store (each command that writes wakes it through a local socket, and it also notices changes within a second without one), and every `sync_poll_seconds`. When a command of another version wakes it, as after an upgrade, the daemon stops and a new one starts. While sync is enabled, a command that changes something starts the daemon if it is not running, without waiting for it; set `TRACKER_DAEMON=off` to prevent that. If the daemon cannot listen for wake-ups, it syncs once and exits instead. `tracker sync now` waits for a sync the daemon is running rather than failing. It writes to `daemon.log` in the Tracker home. One daemon runs per store, so a second `start` exits with code 4; it exits with code 2 if sync is not enabled, and the daemon stops by itself when sync is disabled. `daemon stop` and `daemon restart` stop it safely at any point, and `daemon status` shows whether it runs. `daemon install` writes a launchd agent (macOS) or systemd user unit (Linux) that starts the daemon at login, and prints the command that loads it.

If the relay is restored from an older backup and loses records this device already has, sync stops for the affected streams and says to run `tracker sync repair`; it never repairs on its own. `tracker sync repair` registers this device, or the account, again if the relay lost them (an invite code may be needed, the phrase is not), re-appends keyring records the relay lost, pulls every stream from the start, and pushes every op in the local log, so the relay again holds everything this device holds. Every step can be repeated, so an interrupted repair can simply be run again; local history is never deleted. Run it on each device. `tracker sync repair --relay <origin>` does the same against another relay and switches to it only when it succeeds; it is the only way to move an enrolled store, and it restarts a running daemon.

`--secret-store` chooses where this device's keys are kept: `os` (the Keychain or the Secret Service) or `file` (an owner-only file in the Tracker home). The default is `file` on macOS, where the Keychain prompts after every upgrade ([ADR 0008](adr/0008-macos-secret-file-default.md)), and `os` elsewhere. `TRACKER_RELAY_URL` connects through another address than the origin, such as `http://127.0.0.1:8080` for a relay on the same machine; plain HTTP is accepted only to a loopback address.

## Output and exit codes

When stdout is a terminal, the human-readable results of `list`, `next`, `find` and `dep list` go through a pager: `TRACKER_PAGER`, else `PAGER`, else `less -FRX`, which exits at once when the results fit on the screen. `--no-pager`, or `TRACKER_PAGER=cat`, turns it off. `--json` and piped output are never paged.

Data is written to stdout. Warnings are written to stderr. `import` and `admin rebuild` warn about operations that were kept but skipped because their kind, version or body is not usable. `--json` stdout remains valid JSON when warnings are present. Completing a blocked task succeeds and warns with the names of its open blockers.

Errors are printed to stderr as `error: <message>`. When the input itself is invalid (code 2), the command's usage follows, as for any other usage error.

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Other error |
| 2 | Usage or invalid input |
| 3 | Task or project not found |
| 4 | Conflict, including an invalid status transition or ambiguous ID |
| 5 | Sync failed, including an unreachable relay |
| 141 | The reader of the output stopped early, as `head` does; nothing is printed, as for other commands killed by `SIGPIPE` |

ID prefixes are shortest unique hexadecimal prefixes of at least four characters. JSON always contains full UUIDs, and the task's `name`.

See [JSON schema](json-schema.md) and [data paths](data-paths.md).
