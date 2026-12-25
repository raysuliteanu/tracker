---
name: tracker
description: Use Tracker to capture and manage personal tasks and project work from any coding project. Use when asked to record work, inspect what is next, start a task, complete a task, or automate the Tracker CLI.
---

# Tracker CLI

Tracker is an offline-first, non-interactive personal task CLI. Use it to record real project work without reading Tracker's implementation documents.

## Rules

- Do not prompt the user through Tracker; commands never ask for interactive input.
- Dates (`--due`): `YYYY-MM-DD` always works; also `today`, `tomorrow`, `3d`/`2w`/`1m` from today, a weekday such as `fri` (the next one), or a numeric date in the user's `date_format` setting (`DD-MM-YYYY` or `MM-DD-YYYY`). Prefer `YYYY-MM-DD` in scripts. Text output shows dates in `date_format`; `--json` is always ISO. `add` and `edit` print the stored date.
- Field limits: title 1–200 characters on one line; notes at most 32 KiB, any text; labels 1–50 characters on one line, no commas, at most 20 per task; project names 1–100 characters on one line, no commas, unique in the store ignoring case; display names 1–50 characters on one line; project keys 2–10 ASCII letters or digits, starting with a letter. Titles, labels and names may use any script; Tracker stores them in Unicode NFC with whitespace at the ends removed, and refuses invisible and control characters (tabs, escapes, zero-width spaces, text-direction marks), except the zero-width joiner and non-joiner. Over a limit, or with a refused character, the command exits 2, names the character by code point (such as `U+200B`), and stores nothing. A project name another project has exits 4 and names that project.
- Notes open `$EDITOR` only when `--edit-notes` is explicitly requested. `config edit` opens it only on request. `add` and `edit` accept `--notes` values that start with a hyphen, such as `--notes "- first item"`.
- Put `--json` before a data command when automation needs structured output, for example `tracker --json next`.
- Text output, warnings and errors show control characters (except tabs) and text-direction characters as escapes such as `\u{1b}`; `--json` values are exact. Read titles, notes and names from `--json`.
- Data is written to stdout. Warnings go to stderr; JSON stdout remains valid when warnings exist. Completing a blocked task succeeds and warns with the names of its open blockers. `import` and `admin rebuild` warn when they keep but skip operations they cannot use. A state import also warns of owners and assignees who are not the exporting person, which it keeps, and when the exported Inbox is not the importing store's Inbox.
- Tasks are shown by name, such as `TRK-12`: a project key and a number. Use names when talking to people and in commit messages. Commands accept a name in any letter case, or an unambiguous prefix (at least 4 characters) of the hexadecimal task ID.
- A name never silently changes meaning. If it is ambiguous, the command exits with 4, changes nothing, and lists longer names such as `TRK-12.5c`; use one of those.
- JSON contains the `name` and the full UUID as `id`. Names can be null in data from older versions.
- Never infer success from output text. Check the exit status.

## Commands

```text
tracker add <title> [--project <name-or-id>] [--due <date>]
                    [--priority low|medium|high] [--label <label>]
                    [--notes <text>] [--edit-notes]
                    [--recur daily|weekly:mon,wed|monthly:31|every:3]
                    [--deps <task>,<task>] [--for <person>]
tracker done|start|wait|cancel|reopen <task>
tracker edit <task> [--title <title>] [--notes <text>]
                 [--due <date> | --clear-due]
                 [--priority low|medium|high | --clear-priority]
                 [--label <label>] [--unlabel <label>] [--position <key>]
                 [--recur daily|weekly:mon,wed|monthly:31|every:3]
                 [--clear-recur]
tracker tui            # interactive terminal UI for people; agents use the commands
tracker move <task> --project <name-or-id>
tracker move --all-from <name-or-id> --project <name-or-id>
tracker next [--explain] [--project <name-or-id> | --all-projects] [--label <label>]
             [--for <person> | --everyone]
tracker list [--project <name-or-id> | --all-projects] [--label <label>]
             [--status pending|active|waiting|done|cancelled]
             [--due <date>] [--priority low|medium|high] [--for <person>]
             [--sort name|created|due|priority|title] [--reverse]
tracker find <text> [--project <name-or-id> | --all-projects] [--label <label>]
             [--sort name|created|due|priority|title] [--reverse]
tracker labels [--project <name-or-id> | --all-projects]
tracker view <task>
tracker activity [<task> | --project <name-or-id>] [--limit <n>]   # history, oldest first
tracker assign <task>... <person>   # several tasks at once; the person comes last
tracker unassign <task>...
tracker dep add <task> <blocker>
tracker dep list <task>
tracker dep remove <task> <blocker>
tracker project            # the project add would use here (.tracker.toml, default_project, Inbox)
tracker project list [--all]
tracker project add <name> [--key <key>]
tracker project key [<name-or-key-or-id> [<new-key>]]   # prints the key unless given a new one
tracker project rename <name-or-id> <new-name>
tracker project archive <name-or-id>
tracker project ranking <name-or-id> computed|explicit
tracker admin rebuild
tracker export [--format state|log]
tracker import <path>      # into an empty store; a state import keeps IDs, names, times, and the user's tasks as theirs
tracker config show|get|set|edit|path
tracker doctor [--offline] [--redact]   # check the installation; changes nothing
tracker sync enable --relay <https-origin> [--invite <code>] [--secret-store os|file]
tracker sync enable --relay <https-origin> --join [--phrase-stdin]
tracker sync enable --relay <https-origin> --resume [--phrase-stdin]
tracker sync now
tracker sync status
tracker sync accept
tracker sync repair [--relay <https-origin>] [--invite <code>]
tracker sync disable
tracker sync devices                     # the account's devices and their states
tracker sync devices remove <device> [--phrase-stdin]   # another device; needs the recovery phrase
tracker sync devices retire [--yes]      # this device; no phrase
tracker daemon start|stop|status|restart|install
tracker share id                         # print my share code (needs sync and a name)
tracker share invite <project> <code>    # owner only; not the Inbox
tracker share invites                    # invitations to answer, and mine not accepted yet
tracker share accept <number> (--from <sender-code> | --unverified)
tracker share decline <number>
tracker share members <project>
tracker share remove <project> <person>  # owner only; also withdraws an invitation
tracker share leave <project>            # member only; rejoin undoes it
tracker share rejoin <project>
tracker share alias <project> [<key>]    # show or change the local key of a project shared with me
tracker completions bash|zsh|fish
tracker version
```

The first command creates an Inbox project and uses it as the fallback default. Set `tracker config set default_project <name-or-uuid>` to capture subsequent `add` commands in another project without `--project`; `next`, `list`, `find` and `labels` then show only that project unless given `--project` or `--all-projects`. A `.tracker.toml` (`project = "<name>"`) in the working directory or above replaces `default_project` for commands run there; `tracker config path` names it, and bare `tracker project` prints the project in effect. `--project` wins over both, so pass `--project` explicitly when the default may differ from the project you mean. `sync_poll` (a duration such as `30s`, `5m` or `2h`, from `15s` to `1d`; default `5m`) sets how often the sync daemon polls. `tui_theme` (`auto`, `dark`, `light`) and `tui_colors` (`role=colour` pairs) only affect the terminal UI. `sync enable` prints a new account's recovery phrase once; never store or log it. To join without a terminal, pipe the phrase to `--phrase-stdin`. A `warning: sync ...` line on stderr means sync needs attention; `tracker sync status` explains it, and the command itself still succeeded. When a command fails for a reason outside the command itself (a `.tracker.toml` that cannot be read, a store that does not open, a relay that does not answer), run `tracker --json doctor`: it changes nothing, never prompts, and returns `kind: "doctor"` with `checks`, each with `area`, `status` (`ok`, `warn`, `fail` or `skip`), `message` and `fix` (what to do, often a command; null when nothing needs doing), and the counts `failed`, `warnings` and `skipped`. It exits 1 when a check fails, 0 otherwise. `--offline` skips the relay; `--redact` hides the relay's address and share codes. A `completions` check warns when a saved shell completion script is older than this tracker, with the command that rewrites it. `warning: N changes from a newer version of Tracker are kept but not applied` means another device runs a newer Tracker; those changes take effect after an upgrade. With sync enabled, writes start the background daemon automatically; set `TRACKER_DAEMON=off` to prevent that. Projects default to computed ranking. Archived projects are hidden from active views. Anywhere a project is expected, use its key, its name, or its full UUID; `tracker project list` shows them. A key is tried before a name, and a name matches whatever its letter case or Unicode spelling. If two projects answer to one name (as when a project shared with the user is named like one of theirs), the command exits 4 and lists their keys; use a key. `project add` prints the key. Without `--key`, Tracker derives one from the name; a name with no ASCII letters, such as "東京", gets `PRJ`, `PRJ2` and so on, and `project add` notes on stderr how to choose one with `tracker project key <key> <new-key>`.

Devices: `sync devices` shows each device of the account by the start of its ID and its name, with its state on the account's device list: `live`, `retired`, `removed`, or `not on the device list` (a join that did not finish); without a device list (an account that only older versions used) it shows no states. Name a device by the start of its ID or its name as shown; an unknown device exits 3 and one that fits two devices (as two with the same host name) exits 4, listing them. `sync devices remove <device>` removes another device of the account: it needs the recovery phrase, so run it only when the user asks, and never type or store the phrase yourself; without a terminal the user pipes it with `--phrase-stdin`. It says on stderr, before the phrase, what removal does: the device can no longer sync, changes it had not sent are lost, it keeps what it already has (this version does not change the keys), and every other device must run this version or later. It exits 4 for this device itself (retire it instead), for a device with more changes than the relay accepts, or when the account's changes kept arriving (run it again); 2 for a phrase of another account; 5 when the relay keeps no device lists. If the relay could not be reached partway it says the removal is not finished, exits 0, and `sync now` finishes it (`sync now` prints `finished removing ...`); until then `sync devices`, `sync status` (`--json`: `device_removals_waiting`) and `doctor` list it. Removing a device already removed exits 0, says so and needs no phrase. `sync devices retire` takes this device out of the account: it sends what is unsent, turns sync off and keeps the tasks; it cannot be undone except by joining again as a new device, so run it only when the user asks. It asks first and needs `--yes` without a terminal (exit 2), and exits 4 when the account has no device list yet, naming the `sync enable --join` that creates one with the phrase. On a device that was removed or retired, `sync now` and every other sync command exit 5 with `this device was removed from your account on <date>` (or `retired`); its tasks stay, `sync status` shows `this device: removed ...` (`--json`: `device_state`), plain `sync enable` exits 4, and only `sync enable --relay <origin> --join` with the phrase syncs it again, as a new device. A device that is enrolled but not on the device list does not sync; every command warns, and `sync enable --relay <origin> --join` with the phrase finishes adding it under the same ID. When the daemon finds that this device was removed, the next command's `warning:` line says it once. After a removal, a project that someone else owns and shares with the user still accepts what the removed device signs until its owner's device syncs: that is a wait, not a failure (`warning: <project> waits for its owner's device, after you removed <device>`, `sync status` `waiting`, `doctor` warns), and it clears by itself. If a removed device signed more changes in a shared project than the relay accepts, the warning says `sync is failing` and names `TRACKER_SERVER_MAX_CUT_DIGESTS`; if the project's changes kept arriving while the owner's device did this, the warning says it did not finish and the next sync tries again, with nothing for the user to do; if the relay does not serve the list of which changes of a removed device count, `sync now` exits 5 with `sync failed for <project>`; tell the user to contact whoever runs the relay.

Completing a recurring task creates its next occurrence, due after both today and the task's own due date. Completing early therefore skips to the following date, and completing late does not create the missed ones. `tracker view` on the completed task shows the new one under "Occurrence created".

A person is `me`, a display name in the task's project (ignoring case), or a share code prefix of at least 4 letters. `next` shows tasks assigned to me and unassigned ones; `--for <person>` only that person's, `--everyone` all. `list` shows every task unless given `--for`. In a project that is not shared the only person is `me`. Tasks assigned to `me` before joining a sync account are reassigned to the account's person, so they stay mine on every device. An unknown person exits with 3; a name that fits two people exits with 4 and lists them; either way nothing changes. Text output names people only where that says something: in a project with other people (its roster lists someone besides the user who has not left or been removed), `view` shows `Created by:` and `Assigned to:`, `list` adds `assigned=<person>` and `next` adds `[assigned to <person>]`; in a project with only the user these are left out, except an assignee who is someone else. `list` and `next` never name the creator. To tell who created or has a task, read `--json`, which always has both.

Sharing: set a display name first with `tracker config set name <name>` (1–50 characters, one line, as the field limits above say); `share id` and `share invite` fail with 2 without it, and without sync. Both people must use the same relay. Never pass `--unverified` on your own: an invitation's project and owner names are claims by its sender, so ask the user to confirm the sender's full share code, which `share invites` shows, with the person by another channel, and pass it with `--from`. `accept` and `decline` look for new invitations on the relay when the number is not on the device yet; if the relay cannot be reached then, they exit 5 and change nothing. A refused `accept` exits 2 (sender not verified) or 4 (sender differs from `--from`, or the invitation cannot be accepted) and changes nothing. `share invite` of the Inbox, or of a project someone else owns, exits 4; a code with no account on the relay exits 3. Only a project's owner can rename it, archive it, change its ranking mode or its key: in a project shared with the user these commands exit 4, name the owner and change nothing; to show a shared project's tasks under another key on this device, use `share alias`. Tasks of a project the user left stay in the store and are left out of `next` and `list` unless `--project` names it; `project list` marks it `[left]`. `share remove <project> <person>` removes a person (by name or share code prefix, as `share members` shows them) or withdraws their invitation; it cannot be undone except by inviting them again, so run it only when the user asks. It prints who was removed, how many of their open tasks became unassigned and how many people got the project's new key, and never prompts; if the relay could not be reached partway it says the removal is not finished, exits 0, and the next sync finishes it. It exits 5 when the relay does not support removing people, 3 for a person not among the project's people, and 4 for a project someone else owns, yourself, or a project with more changes than the relay accepts for a removal. If a removal from the project was begun, on this or another of the user's devices, and is not finished, it refuses to remove anyone else (exit 4) and names the person whose removal is unfinished; run `tracker sync now` to finish it, then try again. Naming a person who was already removed exits 0 and says so, finishing an unfinished removal of them first. A removed person cannot be assigned tasks (exit 4). A shared project that waits for its owner's new key or for its owner's device to finish a removal is not a failure: the `warning:` line says what it waits for, `sync status` shows it as `waiting` (`--json`: `waiting`, with `last_error` null), `doctor` warns and exits 0, and it clears by itself once the owner's device syncs. On the removed person's device, a one-time `warning: you were removed from <project> by <owner>` follows the next sync; its tasks stay, left out of `next` and `list` as for a left project, and `project list` marks it `[removed]`. While a store holds a shared project, `sync repair --relay` exits 4. `sync repair` prints what it restored in each shared project (`--json`: `shared_projects`, each with an `outcome`); a project that `waits_for_owner` or `stopped` makes it exit 5 after printing, and running it again once the project's owner has run repair finishes it; a project that removed the user is `removed`, which restores nothing and does not make it fail. It also prints what it returned of the account's device list (`--json`: `device_list`, with `entries_restored` and the `manifests_restored` device IDs) and of the device lists of the people the user shares with (`account_lists`, each with the person, `entries_restored` and an `outcome`: `complete`, `waits_for_account` (the rest waits for that person's own repair), `refused` (with `index`; it waits for theirs or the owner's) or `stopped` (with `error`)); none of these makes it fail. Each shared project adds `device_cut_manifests_restored`, each with `person` and `device`. `sync repair` exits 5 before anything else when the relay keeps no device lists, when it holds a device list entry other than the one this device verified, or when this device lacks what the relay needs for a removal (run repair on another device of the account); the message says what to do; do not just run it again. A shared project whose owner's key another project in the store uses gets a local alias, derived at `share accept` or the next sync and printed by `share accept`: its tasks are named and found by the alias (`YC-3`), and the owner's key finds them only where no key shown in the store does, so use the names that commands print. An alias is never synced; `share alias` changes it (exit 2 for an invalid key, 4 if it is taken or the project is not shared with the user). A `warning:` line that names `tracker share invites` means an invitation waits for the user's answer; do not answer it for them. A warning that changes to a shared project were not sent means this device holds a change only the owner may make (as from an older version); it is never sent, the next sync clears the warning, and the change shows on this device only until the owner makes it.

`list` and `find` show tasks in name order (project key, then number) unless `--sort` is given. Use `next`, not `list`, to decide what to work on.

## JSON and schema

Every data command accepts `--json` and emits an object with `schema_version: 1` and a tagged `result`. Example:

```json
{
  "schema_version": 1,
  "result": {
    "kind": "task",
    "data": {
      "id": "full-uuid",
      "project": "project-uuid",
      "title": "Example",
      "status": "pending"
    }
  }
}
```

`next` uses `kind: "tasks"`. Ranked results include `score` and `factors`; factor contributions sum to the score. Blocked ranked tasks also include `blocked_by`, with each open blocker's full `id`, `title`, `assignee`, `assignee_name`, `assigned_to_me`, `created_by`, `created_by_name` and `created_by_me`. Task `assignee` is the assigned person's ID or null; `assignee_name` names them as lists do (`me`, a display name or a share code start; null when unassigned) and `assigned_to_me` is true for the user's own tasks. `created_by` is the ID of the person who created the task, `created_by_name` names them as `assignee_name` does, and `created_by_me` is true when the user created it; every task has them, in every project. `assign` and `unassign` return `kind: "tasks"`. `view` returns `kind: "task_details"`, adding `project_name`, `dependencies`, and `blocked_by` to the full task fields. Dependency commands return `kind: "dependencies"` with full task/blocker IDs and dependency state. Task JSON includes the optional `recurrence` rule and `occurrence_created` successor ID. `add`, status changes, and `edit` return `kind: "task"` with full task fields. Project commands return `kind: "project"`. `move` returns `kind: "moved"`, an array of the new tasks, each with `from` set to the original ID. `view` includes `moved_to` when a task was moved. `share id` returns `kind: "share_id"` with `share_code` and `warnings`; `share invite` returns `kind: "invited"`; `share invites` returns `kind: "invitations"` with `received` (each with `number`, the sender's full `sender_code`, `verified`, and the unverified `project_name` and `owner_name`) and `sent`; `share accept` returns `kind: "joined"` with the project's `key` here, and `owner_key` when that is a local alias; `share alias` returns `kind: "alias"` with `owner_key` and `alias` (null without one); `share members` reads only the store (no relay, no waiting for a sync) and returns `kind: "members"` with `me` (the user's person ID) and `people` (`name`, `share_code`, `me`, `owner`, `state`: `owner`, `invited`, `accepted`, `left` or `removed`); `share remove` returns `kind: "removed"` with `person`, `name`, `share_code`, `invitation` (true when an invitation was withdrawn), `complete`, `unassigned`, `key_updates` and `warnings`; `share leave` and `rejoin` return `kind: "left"` and `"rejoined"`; `share decline` returns a message. `sync devices` returns `kind: "devices"` with `device_list` and `devices`, each with `id`, `short_id`, `name`, `current`, `state` (`live`, `retired`, `removed`, `not_listed`, or null without a device list), `added`, `state_since` and `removal_waiting`; `sync devices remove` returns `kind: "device_removed"` with `device`, `outcome` (`removed`, `already_removed` or `waiting`), `changes` and `warnings`; `sync devices retire` returns `kind: "device_retired"` with `outcome` (`retired` or `waiting`), `unsent` and `warnings`. `project list` adds `left: true` to a project the user left and `removed: true` to one its owner removed the user from, and project objects add `owner_key` when `key` is a local alias; every project object has `shared`, `role` (`owner` or `member`) and `people` (roster size, 1 when not shared), as this device last synced. `activity` returns `kind: "activity"` with `project`, `task` (null for a project's log) and `entries`, oldest first: each has the op's `op`, `time` (UTC milliseconds), `actor`, `actor_name`, `device`, a `signer` object only when someone other than the actor uploaded it (text: `Dana, uploaded by Ray`), `op_kind`, a `description`, and `changes`, each tagged by `change` (such as `task_field` with `field`, `from` and `to`) with a non-null `replaced_by` when a later change replaced its value; a `person_field` change has `joined: true` when it is the person's first in the project (an invitee accepting, or the owner sharing). Text output escapes control characters and shortens long values; JSON has them in full.

Moving a task cancels the original and creates a copy with a **new ID**. Use the returned ID afterwards. Read stderr for dependencies that were dropped.

The generated command schema is `docs/json-schema.json` in the [Tracker repository](https://github.com/raysuliteanu/tracker). Export documents use the separate `docs/export-schema.json`.

Human-readable `list`, `next`, `find` and `dep list` output goes through a pager only when stdout is a terminal; agents reading piped output or `--json` are unaffected. Use `--no-pager` if a terminal is attached but paging is unwanted.

## Exit codes

- `0`: success.
- `1`: other error, or `tracker doctor` found a problem.
- `2`: usage or invalid input.
- `3`: task, project, person, device or invitation not found.
- `4`: conflict, including invalid transitions, ambiguous names, people, devices or ID prefixes, a project key that is already used, and moving a task that is closed or was already moved. Nothing was changed. If another process may have completed the task first, check it with `tracker view`.
- `5`: sync failed, including an unreachable relay (`tracker sync now`).
- `141`: the output's reader stopped early, as with `tracker list | head`; not an error.

## Data path

Config (`config.toml`) and data (the database and sync secrets) are in separate directories; see the user guide, `USER_GUIDE.md`. `TRACKER_HOME` puts both in one directory. `tracker config path` prints the config and database paths in use; never put the database or secrets in a dotfile repository. Do not edit SQLite directly through Tracker workflows.

## Short workflow

```bash
# Capture work; the output has the task's name.
tracker --json add "Implement the requested change" --project contextus --label work

# See what is next as JSON.
tracker --json next --project contextus

# Start the task by name. If it warns that the task is already active,
# someone else may be working on it: ask before continuing.
tracker start <task>

# Re-read or edit when necessary, then complete it.
tracker --json next --explain --project contextus
tracker done <task>
```

If a project name is not recognized, create it first with `tracker project add contextus`.
