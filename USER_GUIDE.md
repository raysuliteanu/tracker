# Tracker user guide

Tracker is a task manager for the terminal. It keeps your tasks on your own
machine, answers "what should I do next?", and can sync between your own devices
with end-to-end encryption. This guide covers everything a user needs; people
running their own sync relay also want [Self-hosting a sync relay](docs/self-hosting.md).
[ARCHITECTURE.md](ARCHITECTURE.md) explains how Tracker is built.

Run `tracker help` or `tracker <command> --help` for every option of a command.

## Contents

1. [Introduction](#1-introduction)
2. [Installing](#2-installing)
3. [Getting started](#3-getting-started)
4. [Working with tasks](#4-working-with-tasks)
5. [Projects](#5-projects)
6. [Dependencies](#6-dependencies)
7. [Recurring tasks](#7-recurring-tasks)
8. [Configuration and files](#8-configuration-and-files)
9. [Syncing your devices](#9-syncing-your-devices)
10. [Sharing a project](#10-sharing-a-project)
11. [Your data](#11-your-data)
12. [Scripting and AI agents](#12-scripting-and-ai-agents)
13. [The terminal UI](#13-the-terminal-ui)
14. [Reference](#14-reference)

## 1. Introduction

Every task lives in a project and has a status, and optionally notes, a due
date, a priority, labels, blockers and a repeat rule. `tracker next` ranks your
open tasks so the most pressing come first, and explains why when asked.

- **Offline first.** Every command works without a network. Your tasks are in a
  local SQLite database.
- **Fast.** Commands answer in well under a tenth of a second with thousands of
  tasks.
- **Optional sync.** Your devices can share tasks through a relay that stores
  only encrypted data. You can run the relay yourself.
- **Scriptable.** Every command has versioned JSON output and documented exit
  codes, and an agent skill lets AI coding agents use Tracker.

Tracker is a work in progress: interfaces and stored formats may still change
before a stable release.

## 2. Installing

### From a release

Each [release](https://github.com/raysuliteanu/tracker/releases) has prebuilt
binaries for macOS and Linux, on arm64 and x86_64. Download the `tracker-cli`
archive for your machine, check it against its `.sha256` file, and put the
`tracker` and `tracker-tui` binaries on your `PATH`. The binaries are not
notarized by Apple: if macOS blocks them after a download in a browser, run
`xattr -d com.apple.quarantine tracker tracker-tui` on them once. Or let
[cargo-binstall](https://github.com/cargo-bins/cargo-binstall) install them:

```sh
cargo binstall --git https://github.com/raysuliteanu/tracker tracker-cli
```

`--git` is needed because Tracker is not published on crates.io.

### From source

Install Rust with `rustup`, then, in a checkout of the repository:

```sh
cargo install --path crates/tracker-cli
```

The binaries go to Cargo's binary directory, normally `~/.cargo/bin`. A build
with `--no-default-features` leaves out sync and the terminal UI: it has no
`sync`, `daemon` or `tui` commands, no `tracker-tui`, and no network or
encryption code. Add `--features tui` or `--features sync` to keep one of them.

### Shell completions

`tracker completions bash|zsh|fish` prints a completion script. Save it in a
folder your shell loads completions from, creating the folder if needed.

**zsh** loads completions from the folders in `$fpath`. To see them, run
`print -l $fpath`; if one of your own is listed (such as `~/.zsh/completions`),
save `_tracker` there. Otherwise create one:

```sh
mkdir -p ~/.zfunc
tracker completions zsh > ~/.zfunc/_tracker
```

and add it to `fpath` in `~/.zshrc`, before `compinit` runs (with Oh My Zsh,
before it is sourced):

```sh
fpath=(~/.zfunc $fpath)
```

Then start a new shell. zsh caches completions: if `tracker` still does not
complete, run `rm -f ~/.zcompdump* && exec zsh`.

**fish** loads `~/.config/fish/completions` on its own:

```sh
mkdir -p ~/.config/fish/completions
tracker completions fish > ~/.config/fish/completions/tracker.fish
```

**bash**, with the bash-completion package (version 2) installed, loads
`~/.local/share/bash-completion/completions` on its own:

```sh
mkdir -p ~/.local/share/bash-completion/completions
tracker completions bash > ~/.local/share/bash-completion/completions/tracker
```

Repeat the command after upgrading Tracker, so new commands and options
complete. In a checkout of the repository, `just completions zsh` (or `bash`,
`fish`) does it with the installed `tracker`, after `just install`; give a
folder as a second argument if your shell looks elsewhere. `tracker doctor`
warns when a script saved in one of the folders above is out of date
([§8](#checking-the-installation)).

### Upgrading

Install the new version the same way. The first command after an upgrade may
update the database's format, and an older version cannot open it afterwards,
so keep a backup of the data directory ([§11](#11-your-data)) before
upgrading. A running sync daemon replaces itself with the new version on the
next command that changes something.

`tracker version` prints the version and the commit it was built from.

## 3. Getting started

```sh
tracker add "Write my first task"
tracker next
tracker start INBOX-1
tracker done INBOX-1
```

The first command creates the **Inbox** project, where tasks go unless you say
otherwise. Each task gets a name made of its project's key and a number, such as
`INBOX-1`; commands accept the name in any letter case.

From here:

- `tracker add "Title" --due 2026-12-31 --priority high --label work` captures
  a task with details.
- `tracker list` shows every task with its status; `tracker view INBOX-1` shows
  everything about one.
- `tracker project add Work` creates a project, and
  `tracker config set default_project Work` makes it the default.
- `tracker tui` (or `tracker-tui`) opens the same tasks in a terminal UI, if
  you would rather browse than type commands ([§13](#13-the-terminal-ui)).

## 4. Working with tasks

### Adding

```sh
tracker add "Write the report" --project Work --due 2026-12-21 \
  --priority high --label work --label writing --notes "Two pages"
```

| Option | Meaning |
| --- | --- |
| `--project <project>` | The project, by name, key or ID. Without it, the default project ([§5](#default-project)), else the Inbox. |
| `--due <date>` | A due date ([below](#dates)). Dates only, no times. |
| `--priority low\|medium\|high` | A priority. The scale is fixed. |
| `--label <label>` | A label; repeat for more. |
| `--notes <text>` | Notes, on as many lines as you like. Values starting with a hyphen work: `--notes "- first item"`. |
| `--edit-notes` | Write the notes in `$EDITOR` instead. |
| `--recur <rule>` | Repeat the task ([§7](#7-recurring-tasks)). |
| `--deps <task>,<task>` | Tasks that block this one ([§6](#6-dependencies)). |
| `--for <person>` | Assign the task to a person ([below](#assigning)). |

Tracker limits what it accepts, so every task stays small enough to sync:

| Field | Limit |
| --- | --- |
| Title | 1 to 200 characters, on one line |
| Notes | at most 32 KiB, any text |
| Label | 1 to 50 characters on one line, without commas; at most 20 per task |
| Project name | 1 to 100 characters on one line, without commas; no other project may have the same name |
| Display name | 1 to 50 characters, on one line |

Titles, labels, project names and display names can be in any language and
script. Tracker stores them in one spelling (Unicode NFC), so an accented
letter typed as one character or as a letter and an accent becomes the same
text, and removes spaces at the start and end. They cannot hold invisible or
control characters, such as a tab, an escape, a zero-width space or a
text-direction mark; the zero-width joiner and non-joiner, which Persian,
several Indic scripts and compound emoji need, are allowed. Notes are stored
exactly as written.

A value over a limit, or with a character it cannot hold, fails with exit code
2, names the character by its code point (such as `U+200B`), and changes
nothing. Values stored before these limits existed, or received from another
device, are kept, and any label can still be removed.

Labels are compared exactly: `Bug` and `bug` are two labels. A label given to
`--label`, `--unlabel` or a filter is normalized in the same way first.

### Dates

`--due` on `add`, `edit` and `list` takes:

| Form | Means |
| --- | --- |
| `2026-12-31` | that date; ISO dates always work |
| `31-12-2026` or `12-31-2026` | that date, when `date_format` is `DD-MM-YYYY` or `MM-DD-YYYY` ([§8](#settings)) |
| `today`, `tomorrow` | as named |
| `3d`, `2w`, `1m` | that many days, weeks or months from today; a month that is too short ends on its last day |
| `mon` to `sun`, or `friday` | the next such weekday after today; on a Friday, `fri` is a week away |

A relative date is worked out once, in local time, when the command runs, and
stored as a plain date: a task added with `--due 3d` stays due on that day.
`add` and `edit` print the date they stored, such as
`added INBOX-3 (due 2026-12-22)`. Dates are shown in the `date_format`
setting everywhere except `--json` output, which is always ISO.

### Status

| Status | Meaning |
| --- | --- |
| pending | Open, not started. New tasks start here. |
| active | Open, being worked on. |
| waiting | Open, deliberately on hold; left out of `next`. |
| done | Completed. |
| cancelled | Abandoned. |

```sh
tracker start INBOX-1     # pending or waiting → active
tracker wait INBOX-1      # pending or active → waiting
tracker done INBOX-1      # any open status → done
tracker cancel INBOX-1    # any open status → cancelled
tracker reopen INBOX-1    # done or cancelled → pending
```

A transition that is not allowed, such as reopening an open task, fails with
exit code 4. `start` on a task that is already active changes nothing, and warns
when it was started, since someone else may be working on it. Completing a task
that is still blocked works, and warns with the names of its open blockers.

### Editing and viewing

`tracker edit <task>` changes any field: `--title`, `--notes` or `--edit-notes`,
`--due` or `--clear-due`, `--priority` or `--clear-priority`, `--label` and
`--unlabel`, `--recur` or `--clear-recur`, and `--position`
([§5](#ranking)).

`tracker view <task>` shows everything about a task: its name and ID, project,
status, fields, timestamps, notes, dependencies and open blockers, and, in a
project with other people, who created it and who it is assigned to
([§4](#assigning)). Times are
shown in your local time zone with its offset, such as
`2026-12-18 16:57:50 -08:00`.

### History

`tracker activity <task>` shows a task's history, and
`tracker activity --project <project>` a project's; with neither, the project
`add` would use here. Each line is one change: when, who made it, and what
changed, oldest first, with the newest last:

```text
2026-12-18 16:57:50 -08:00  me  created the task "Write docs"; set the priority to high
2026-12-18 17:02:11 -08:00  me  changed the title from "Write docs" to "Write the docs"
2026-12-18 17:05:40 -08:00  me  changed status from pending to active
```

A project's history names the task of each change, as in
`WRK-1: changed status from pending to active`, and also shows the project's
own changes and tasks moved out of it. `--limit <n>` shows only the most recent
`n` changes.

Nothing is lost when two devices change the same field
([§9](#9-syncing-your-devices)): the value that lost stays in the history, and
a value that a change from another device replaced says so, such as
`(overridden by me on device 1a2b3c4d at 2026-12-18 17:06:02 -08:00)`.
Tracker cannot tell whether the two changes were made at the same time or one
after the other, so it notes every value that another device replaced.

In a shared project ([§10](#10-sharing-a-project)) each change names its
person by display name, and `me` for you. The history also shows who invited
whom, who accepted, and who left and rejoined:

```text
2026-12-21 09:12:03 -08:00  me  shared the project, with the display name "Ray"
2026-12-21 09:12:03 -08:00  me  invited Dana to the project
2026-12-21 10:40:17 -08:00  Dana  accepted the invitation, with the display name "Dana"
2026-12-21 11:02:45 -08:00  Dana  left the project
```

The owner's devices may upload a change in a member's name, as with history
from before the project was shared. Every device keeps who uploaded each
change, so such a change says so, as in `Dana, uploaded by Ray`.

Long values are shortened, with their full length, and characters that
could control the terminal are shown as escapes such as `\u{1b}`. `--json`
gives every value in full, with IDs and times beside the words.

### Assigning

A task can be assigned to one person, who is then responsible for it:

```sh
tracker assign WRK-12 dana          # one task
tracker assign WRK-12 WRK-14 me     # several tasks, the person last
tracker unassign WRK-12 WRK-14
tracker add "Cut the trailer" --project Work --for dana
```

A person is named, in `assign` and in every `--for`, by one of:

- `me`, the person this store writes as;
- their display name in the task's project, ignoring case, such as `dana` for
  Dana;
- a prefix of their share code of at least 4 letters, with or without
  `tracker-share-1-` and its dashes.

A display name is tried before a share code. A name that fits two people fails
with exit code 4 and lists them with the start of their share codes; use a
share code prefix instead. A person who is not among the project's people
fails with exit code 3. In both cases nothing changes, for any of the tasks
named. A project that is not shared has one person, me, so assigning to `me`
works everywhere. Tasks assigned to `me` before sync was enabled stay mine on
every device: a device that joins an account assigns them to the account's
person, which their activity shows as an ordinary change.

Who created a task and who has it are shown where they say something: in a
project with other people, that is, one whose roster, as this device last
synced, lists someone besides you who has not left or been removed. There,
`view` shows who created a task, as `Created by:`, and who has it, as
`Assigned to:` (`none` when no one does); `list` adds `assigned=<person>` to
an assigned task, and `next` adds `[assigned to <person>]`. The creator is
the person whose change created the task. In a project where you are the
only person, as in one you have not shared, or one whose other people have
all left, these are left out, except an assignee who is someone else, such
as a person who left with the task still assigned to them:

```text
$ tracker view YT-3          # a project shared with Dana
Cut the trailer
Name:               YT-3
...
Created by:         Dana
Assigned to:        Ray (me)
...
```

`list` and `next` never name the creator. `--for` works the same in every
project.

With `--json`, every task has these fields, in every project: `assignee` is
the person's ID, `assignee_name` names them as lists do, and `assigned_to_me`
is true for your own tasks, whatever your display name; `created_by`,
`created_by_name` and `created_by_me` say the same of who created the task.
Blockers have all six. `assign` and `unassign` print one line per task, or
with `--json` return `kind: "tasks"`.

### Finding work

**`tracker next`** lists open, actionable tasks in rank order, most pressing
first. Waiting tasks are left out. Blocked tasks stay in the list, below the
others, with their open blockers named:

```text
INBOX-1 Write the report
INBOX-2 Book flights
INBOX-3 Send the report [blocked by: Write the report]
```

A task assigned to someone else is not in your next list; unassigned tasks
are in everyone's. `--for <person>` shows only the tasks assigned to that
person, and `--everyone` every task, whoever has it. A blocker that someone
has names them: `[blocked by: Write the report (Dana)]`. Until something is
assigned, the next list is the same as without assignment.

`tracker next --explain` shows each task's score and the factors behind it:

| Factor | Contribution |
| --- | --- |
| Due date | overdue: 1000 plus a point per day overdue, up to 365; due today: 1000; due later: 100 minus 5 per day until it is due, not below 0 |
| Priority | high 300, medium 200, low 100, none 0 |
| Active | 50 when active |
| Blocked | −10,000 while any blocker is open |

Ties go to the older task. In a project with explicit ranking ([§5](#ranking)),
your order replaces the score, mapped onto the same scale so it mixes with
other projects.

**`tracker list`** shows tasks in every status, done and cancelled included,
with their fields, in name order: by project key, then number, so `TRK-9`
comes before `TRK-10`. Filter with `--status`, `--label`, `--due YYYY-MM-DD`,
`--priority` and `--for <person>`, and order with `--sort name|created|due|priority|title` and
`--reverse`. Tasks without a due date or priority come last when sorting by
that field, in either direction.

**`tracker find <text>`** searches the titles and notes of tasks in every
status, and lists them in name order too; it takes the same `--sort` and
`--reverse`. **`tracker labels`** lists
every label with the number of tasks that have it, done ones included.

`next`, `list`, `find` and `labels` all take `--project`, `--all-projects`
([§5](#default-project)) and, except `labels`, `--label`.

### Long output

When the output goes to a terminal, `list`, `next`, `find` and `dep list` show
their results through a pager: `TRACKER_PAGER`, else `PAGER`, else
`less -FRX`, which quits at once when everything fits on the screen.
`--no-pager`, or `TRACKER_PAGER=cat`, turns it off. Output to a pipe, and
`--json`, is never paged.

## 5. Projects

```sh
tracker project add Work --key WRK   # the key is derived from the name if omitted
tracker project list                 # key, name, open tasks; --all adds archived
tracker project rename Work Job
tracker project key Job JOB
tracker project archive Job
```

Anywhere a command takes a project, use its key, its name or its full ID. A
key is tried before a name. A name finds its project whatever its letter case
or spelling, so `--project café` finds "Café". Two projects cannot have the
same name in this sense: `project add` and `project rename` refuse it with
exit code 4 and name the project that has it. If two projects still answer to
one name, as when a project shared with you is named like one of yours, the
command fails with exit code 4 and lists their keys; use a key.

### Keys and task names

A project's **key** is the prefix of its task names, such as `TRK` in `TRK-12`.
It has 2 to 10 letters or digits and starts with a letter; one-letter keys from
older versions still work. `project add` derives one from the name, such as
`YC` for "YouTube channel", unless you pass `--key`, and prints it. Keys use
only ASCII letters and digits, so they can be typed on any keyboard; a name
that gives no key, such as "東京", gets `PRJ`, then `PRJ2` and so on, and
`project add` says so and shows how to choose one with `tracker project key`.
`tracker project key` prints the key of the project in effect where you run it,
and `tracker project key Work` that of Work. After `tracker project key Work WK`
changes it, names with the old key still work, and no other project can take
it.

Numbers count up within a project and are never reused. If two devices give out
the same number before they sync, both tasks keep it and are shown with part of
their ID, such as `TRK-12.5c`; the plain name `TRK-12` is then refused with exit
code 4 and the choices are listed, so a script never changes the wrong task.

Any command that takes a task also accepts an unambiguous prefix of its ID, at
least four hexadecimal characters, as `view` shows it.

### Default project

`tracker config set default_project Work` sends `add` to that project when no
`--project` is given. `next`, `list`, `find` and `labels` then show only that
project too; `--all-projects` shows every project. Without a default, `add`
uses the Inbox and the others show every project. `tracker project list` marks
the default with `(default)`.

If the configured default no longer exists, commands that need it fail and name
it, until you pass `--project` or `--all-projects`, or change the setting.

### A project per directory

A `.tracker.toml` file sets the project for commands run in its directory or
below, such as a code repository with its own project:

```toml
project = "tracker"
```

The value is a project's name, key or ID. Tracker uses the nearest such file
above the current directory, in place of `default_project`: `add` puts tasks
in that project, and `next`, `list`, `find` and `labels` show only its tasks
unless given `--all-projects`. `--project` still wins. `tracker project`, with
nothing after it, prints the project in effect where you run it (here,
`tracker`), and `tracker config path` shows the file in use:

```text
project file: /Users/me/src/tracker/.tracker.toml (project tracker)
```

The file only names a project in your own store; if that project does not
exist, commands fail and name the file. Project names are personal, so you may
prefer to list `.tracker.toml` in your global gitignore rather than commit it.

### Ranking

Each project ranks its tasks one of two ways, set with
`tracker project ranking <project> computed|explicit`:

- **computed** (the default): the score in [§4](#finding-work).
- **explicit**: your own order. Give tasks positions with
  `tracker edit <task> --position <text>`. Positions are compared as plain text,
  so `a` comes before `b` and `a5` falls between `a` and `b`. Tasks without a
  position come after those with one, and blocked tasks still sink to the
  bottom.

### Archiving

`project archive` hides a project and its tasks from `next` and `list`. Tasks
cannot be added to an archived project. While sync is enabled, the Inbox
cannot be archived.

### Moving tasks

```sh
tracker move WRK-3 --project Home        # one task
tracker move --all-from Work --project Home
```

A move copies open tasks to the other project and cancels the originals. Each
copy keeps its title, notes, due date, priority, labels, recurrence, status and
created and started times; it gets a new ID and name, which the command prints,
and loses its explicit position. `tracker view` on the original shows where it
went.

`--all-from` moves every open task of a project and keeps the dependencies
between them. A dependency on an open task that stays behind is dropped, with a
warning naming it. If a reopened recurring task already has a successor, its
copy does not repeat.

Moving a done or cancelled task, moving to an archived project, or repeating a
move fails with exit code 4; moving a task to its own project fails with code 2.

## 6. Dependencies

```sh
tracker dep add WRK-3 WRK-1        # WRK-3 is blocked by WRK-1
tracker dep list WRK-3
tracker dep remove WRK-3 WRK-1
tracker add "Send the report" --deps WRK-1,WRK-2
```

A task is **blocked** while any of its blockers is open: pending, active or
waiting. A cancelled blocker no longer blocks. Blockers must be in the same
project. `add --deps` adds the task and its blockers together; if any blocker
is rejected, nothing is added.

A dependency that would create a cycle is refused. If two devices each add half
of a cycle before syncing, one of the two dependencies is dropped when they
meet, and `dep list` shows it as "dropped to resolve a cycle".

## 7. Recurring tasks

Give a task a repeat rule with `--recur` on `add` or `edit`:

| Rule | Repeats |
| --- | --- |
| `daily` | every day |
| `weekly:mon,wed,fri` | on those weekdays (`mon` to `sun`) |
| `monthly:31` | on that day of the month, 1 to 31; shorter months use their last day |
| `every:3` | every N days |

Completing a recurring task creates its next occurrence, as a new pending task
with the same title, notes, project, priority, labels and rule, but not its
dependencies. Its due date is the first one the rule allows after both the
completion date and the old due date, so finishing early never repeats a date
and finishing late does not create a backlog. `tracker edit <task> --clear-recur`
stops the repeats.

## 8. Configuration and files

### Settings

```sh
tracker config show                         # every setting
tracker config get default_project
tracker config set sync_poll 10m
tracker config edit                         # open config.toml in $EDITOR
tracker config path                         # where the files are
```

| Setting | Meaning | Default |
| --- | --- | --- |
| `default_project` | The project for `add`, and the view for `next`, `list`, `find` and `labels` ([§5](#default-project)), unless a `.tracker.toml` applies ([§5](#a-project-per-directory)). Stored by name. | none |
| `date_format` | How dates are shown and how numeric dates are typed: `YYYY-MM-DD`, `DD-MM-YYYY` or `MM-DD-YYYY` ([§4](#dates)). ISO dates are always accepted, and `--json` always uses them. | `YYYY-MM-DD` |
| `sync_poll` | How often the sync daemon syncs when nothing else wakes it: a number and a unit, `s`, `m`, `h` or `d`, from `15s` to `1d`. Shown in its largest whole unit, so `120s` shows as `2m`. Older files' `sync_poll_seconds` is read, and written as `sync_poll` on the next save. | `5m` |
| `tui_theme` | The terminal UI's colours for a `dark` or `light` background. `auto` uses `COLORFGBG` where the terminal sets it, and dark otherwise ([§13](#13-the-terminal-ui)). | `auto` |
| `tui_colors` | Terminal UI colours for single roles, as `role=colour` pairs separated by commas, such as `active=cyan,focus=#00aa00`. Roles: `focus`, `selected`, `dim`, `active`, `done`, `blocked`, `warning`, `error`. Colours: a name such as `cyan` or `lightblue`, `#rrggbb`, or a 256-colour number. Set it to an empty value to go back to the theme's. | none |
| `name` | The name the people of your shared projects see ([§10](#10-sharing-a-project)): 1 to 50 characters on one line. Changing it changes it in those projects. | none |
| `data_dir` | Where the data lives (below). Edited in the file, not with `config set`. | the platform default |

`config edit` checks the file when the editor closes and puts it back if it is
not valid. Commands never prompt; they open `$EDITOR` only for `config edit`
and `--edit-notes`.

### Where files live

Configuration and data are kept apart, so the configuration can live in a
dotfile repository without the database or the device's sync secrets
([ADR 0010](docs/adr/0010-separate-config-and-data-paths.md)).

| | Linux | macOS |
| --- | --- | --- |
| Config (`config.toml`) | `${XDG_CONFIG_HOME:-~/.config}/tracker/` | `~/Library/Application Support/tracker/`; or `$XDG_CONFIG_HOME/tracker/` when that is set; or `~/.config/tracker/` when `~/.config/tracker/config.toml` exists |
| Data | `${XDG_DATA_HOME:-~/.local/share}/tracker/` | `~/Library/Application Support/tracker/` |

The data directory holds the database (`tracker.sqlite3`), the device's sync
secrets when they are kept in a file (`secrets/`), and the sync daemon's log,
lock and socket. Nothing in the config directory is secret.

To use the same layout on Linux and macOS, keep `config.toml` in
`~/.config/tracker/` on both and set `data_dir` in it:

```toml
schema_version = 1
data_dir = "~/.local/share/tracker"
```

`data_dir` is an absolute path or starts with `~/`. Changing it moves nothing:
run `tracker daemon stop`, move the data directory's contents to the new place,
then edit `config.toml`.

Older versions kept `config.toml` in the data directory. On Linux, and on macOS
with `XDG_CONFIG_HOME` set, the first command moves it to the config directory,
unless one is already there.

`TRACKER_HOME=<dir>` keeps everything, configuration included, in one
directory instead, and ignores `data_dir`. It is useful for a second, separate
store, such as a test.

### Environment variables

| Variable | Effect |
| --- | --- |
| `TRACKER_HOME` | Keep configuration and data in this one directory. |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME` | Where configuration and data go ([above](#where-files-live)). |
| `EDITOR` | The editor for `--edit-notes` and `config edit`. |
| `TRACKER_PAGER`, `PAGER` | The pager for long output ([§4](#long-output)). |
| `TRACKER_DAEMON=off` | Never start the sync daemon automatically. |
| `TRACKER_NO_PROJECT_FILE=1` | Ignore `.tracker.toml` files ([§5](#a-project-per-directory)). |
| `TRACKER_RELAY_URL` | Reach the relay through another address than its origin, such as `http://127.0.0.1:8080` for a relay on the same machine. Plain HTTP only to a loopback address. |
| `TZ` | The time zone for times shown to people. |

### Checking the installation

`tracker doctor` checks that Tracker is set up and working, and says what to
do about each problem, with a command where there is one. It changes nothing
and never prompts, so it is safe to run at any time, and its output can be
pasted into a bug report.

```text
$ tracker doctor
Tracker 0.2.0 (6fa2197), macos aarch64
ok    configuration   ~/.config/tracker/config.toml
ok    store           ~/.local/share/tracker, schema 22
fail  project file    read /home/ray/code/.tracker.toml: Permission denied (os error 13)
                        make it readable by this user, or work outside its directory (as another user, start a login shell with su -)
ok    sync            enabled with https://relay.example
ok    secrets         device keys readable in ~/.local/share/tracker/secrets
ok    relay           https://relay.example answers over HTTPS with a trusted certificate; protocol 1; serves sharing
ok    sign-in         the relay accepts this device
warn  daemon          running version 0.1.0 (pid 4242), not this one (0.2.0 (6fa2197))
                        tracker daemon restart
ok    last sync       2 minutes ago; nothing waiting to be sent
ok    sharing         1 shared project; it needs nothing
ok    completions     ~/.zsh/completions/_tracker is up to date
1 problem, 1 warning.
```

Each line is `ok`, `warn`, `fail`, or `skip` for a check that does not apply
or could not run because an earlier one failed. A failing check does not stop
the others: a store that does not open still lets the project file be read,
and the other way round.

| Area | What is checked |
| --- | --- |
| `configuration` | `config.toml` can be read and is valid |
| `store` | The data directory and database can be written by you; the database opens, and its schema is this version's. An older schema is a warning, since the next command upgrades it; a newer one fails |
| `project file` | A `.tracker.toml` in this directory or above can be read and names a project in the store ([§5](#a-project-per-directory)) |
| `sync` | Whether sync is enabled, disabled, or an earlier `sync enable` stopped half way |
| `secrets` | The device's keys can be read, from the file or the system's credential store, and are this store's |
| `relay` | The relay answers, over a trusted HTTPS connection, in this version's protocol, and serves sharing if the store has shared projects |
| `sign-in` | The relay accepts this device |
| `daemon` | The daemon runs, is this version, and starts at login |
| `last sync` | When sync last succeeded, and how many changes wait to be sent; also `held changes`, `rejected` and `newer changes` when there are any ([§9](#when-sync-needs-attention)) |
| `display name`, `shared project`, `sharing`, `invitations` | A name is set when you have shared projects; shared projects that need something done, by name, such as a removal that is not finished or a project waiting for its owner's new key; invitations that wait for an answer ([§10](#10-sharing-a-project)) |
| `completions` | Each shell completion script saved where [Shell completions](#shell-completions) puts it (`~/.zsh/completions/_tracker`, `~/.zfunc/_tracker`, `~/.local/share/bash-completion/completions/tracker`, `~/.config/fish/completions/tracker.fish`, or under `XDG_DATA_HOME` and `XDG_CONFIG_HOME` when set) is what this version generates. One that is not is a warning, with the command that rewrites it; when there is none in those places the line is `skip` |

Only `relay` and `sign-in` contact the relay, each request with a five-second
limit; `--offline` skips them. Signing in starts a session on the relay, as
every sync does. Everything else reads local files only, and the store is
opened read-only, never upgraded. With the keys in the Keychain, macOS may ask
whether to allow access, as it does for sync.

The output never contains the recovery phrase, keys, tokens, invite codes, or
task and project content, except the names of shared projects that need
something done. It shows the relay's address; `--redact` replaces it, and any
share code, with a placeholder, for a public bug report.

`tracker doctor` exits with code 1 when a check fails, and 0 otherwise;
warnings do not change it. `--json` returns the same checks
([§12](#json-output)).

## 9. Syncing your devices

Tracker syncs your tasks between your own devices through a **relay**: a small
server that stores and forwards encrypted changes. Everything is encrypted on
your devices before it leaves them, with keys the relay never has. You can use a
hosted relay or [run your own](docs/self-hosting.md).

Every command keeps working offline. Changes made on several devices merge field
by field when they meet: when two devices change the same field, the newest
change wins, and the other value stays in the task's history, which
`tracker activity <task>` shows ([§4](#history)).

### Set up the first device

```sh
tracker sync enable --relay https://relay.example.org
```

This prints a **recovery phrase**: `tracker-v1` followed by 24 words. Write it
down or store it in a password manager now. It is shown only once and never
stored on the device. The phrase is the only way to add another device, or to
recover after losing every device. Anyone who has it can read your synced data.

If the relay needs an invite code, add `--invite <code>`. If the command fails
after showing the phrase, for example because the relay was unreachable, run it
again with `--resume` and enter the phrase it showed; running it without
`--resume` would create a second account, so it is refused.

### Add another device

```sh
tracker sync enable --relay https://relay.example.org --join
```

It asks for the phrase without echoing it. Without a terminal, pass the phrase
on standard input with `--phrase-stdin`, for example from a password manager:

```sh
op read "op://Private/Tracker/recovery phrase" \
  | tracker sync enable --relay https://relay.example.org --join --phrase-stdin
pass show tracker/recovery-phrase \
  | tracker sync enable --relay https://relay.example.org --join --phrase-stdin
```

Never pass the phrase as a command-line argument or an environment variable,
where other programs and your shell history can see it.

The device then uses the account's Inbox. If it had tasks in an Inbox of its
own, that project is kept and renamed `Inbox (xxxx)`, and the command shows the
`tracker move --all-from` command that moves its open tasks into the account's
Inbox. An empty local Inbox is archived.

Each device keeps its keys in the operating system's credential store (the
Keychain or the Secret Service) or in an owner-only file in the data directory.
The default is the file on macOS, where the Keychain asks again after every
upgrade ([ADR 0008](docs/adr/0008-macos-secret-file-default.md)), and the credential
store elsewhere; `--secret-store os|file` chooses.

### Day to day

Sync runs in the background. While sync is enabled, the first command that
changes something starts the **daemon**, which syncs at once after every change,
every `sync_poll` (five minutes by default), and when it starts. Only
`sync enable`, `sync now`, `sync devices` and `doctor` contact the relay
themselves, so a slow or unreachable relay never slows other commands down.

```sh
tracker sync status    # state, relay, last success, last error or what it waits for, pending changes
tracker sync now       # sync at once; exit code 5 if it cannot
tracker sync devices   # the account's devices, their states, this one marked
tracker sync disable   # stop all network use; data and pending changes are kept
```

`tracker sync enable --relay <same relay>` turns sync back on after `disable`,
without the phrase, and sends what changed meanwhile.

`sync devices` shows each device by the start of its ID and its name (the host
name it had when it joined), with its state on the account's **device list**,
the signed list of the account's devices that every device checks:

```text
3f9a1c2e  mac-mini     live since 2026-12-12  (this device)
7b20d4e1  linux-box    live since 2026-12-14
c41e9a07  old-macbook  removed 2026-12-24
```

A device is `live`, `retired` (it took itself out), `removed` (another device
removed it), or `not on the device list` (it joined but its join did not
finish; joining again with the phrase finishes it). An account that has synced
only with older versions has no device list yet: `sync devices` then shows no
states, and the first device that joins with this version, or removes a device,
creates it. `sync devices` checks each device's certificate against the
account's key; an invalid one fails the command with exit code 5, since the
relay is then not trustworthy.

### The daemon

| Command | Effect |
| --- | --- |
| `tracker daemon start` | Start it now, in the background. |
| `tracker daemon stop`, `restart` | Stop it safely, or stop and start it. |
| `tracker daemon status` | Whether it runs, and its version. After an upgrade it names both versions until the daemon has updated, which happens on the next change or with `tracker daemon restart`. |
| `tracker daemon install` | Write a launchd agent (macOS) or systemd user unit (Linux) that starts it at login, and print the command that loads it. |

Commands that change something wake the daemon through a local socket, and it
notices other changes within a second. One daemon runs per store: a second
`start` fails with exit code 4, and it fails with code 2 when sync is not
enabled. The daemon stops by itself when sync is disabled, and replaces itself
when a command of another version wakes it. It logs to `daemon.log` in the data
directory. `TRACKER_DAEMON=off` stops commands from starting it.

**Stopping it does not last.** `tracker daemon stop` stops the daemon until the
next command that changes something, in the CLI or the terminal UI, which starts
it again. So you never have to start it yourself, and stopping it is not a way
to work offline:

| Situation | What syncs |
| --- | --- |
| The daemon runs | Every change at once, and other devices' and people's changes within `sync_poll` |
| It is stopped, and you only read (`next`, `list`, `view`) | Nothing. Commands that only read never contact the relay or start the daemon, so what you see is as of the last sync |
| It is stopped, and you change something | That command starts it, and it syncs at once |
| `TRACKER_DAEMON=off` is set | Only `tracker sync now` |
| The device has no network | Nothing, and nothing is lost: changes wait on the device and are sent when the relay can be reached again, at the latest `sync_poll` after the network returns |

After a restart of the machine, the daemon starts at login only if you ran
`tracker daemon install`. Without that, the device gets other devices' changes
from its first change on, or from `tracker sync now`.

### When sync needs attention

While sync is failing, every command prints one `warning: sync ...` line on
stderr, until a sync succeeds; the command itself still works, and `--json`
output is unaffected. `tracker sync status` explains the problem, and `tracker doctor`
([§8](#checking-the-installation)) checks the relay, the device's keys and the
daemon too. When the relay
refused a request, the message ends with `(relay request <id>)`: give that ID to
whoever runs the relay, and they can find the request in its log. Being offline
is normal and is not reported, until a week passes without a successful sync
while changes wait.

When another device runs a newer version of Tracker, some of its changes may
use a format this version does not know. They are kept, and every command
prints `warning: N changes from a newer version of Tracker are kept but not
applied; upgrade tracker`. Upgrading applies them.

- **A change too large for the relay.** A change larger than the relay accepts
  (64 KiB by default) is not sent. Tracker's field limits keep new changes
  under it, but a task created by an older version, with very long notes, can
  exceed it. `tracker sync now` names the task, and the warning stays until it
  is sent; the rest of sync carries on. Editing the task does not help, because
  the original change still waits. Ask whoever runs the relay to raise
  `TRACKER_SERVER_MAX_OP_BYTES` ([self-hosting](docs/self-hosting.md#settings)); the
  next sync sends it.
- **A device whose clock is ahead.** A change from a device whose clock is more
  than a day ahead is held, not applied, so one wrong clock cannot override
  everything else. It is applied once your clock catches up, or at once on this
  device with `tracker sync accept`. Until then, a local edit that one of those
  changes would override is refused with exit code 4.
- **The relay lost data.** If the relay is restored from an older backup and
  lacks records this device has, sync stops for those projects and tells you to
  run `tracker sync repair`. If the relay lost the device itself, as when the
  device joined after the backup was taken, sync says the relay refused this
  device's sign-in and also names the repair. It never repairs on its own. The
  relay refuses a device whose address for it, the origin, differs from the
  relay's own setting in the same way; then repair is refused too, and whoever
  runs the relay should check its origin.

### Removing or retiring a device

A device you no longer use, or have lost, can be taken out of the account. Two
words are used exactly: you **remove** another device, which needs the
recovery phrase, and a device you still have **retires** itself, which does
not.

**Removing a lost or stolen device.** On any other device of the account:

```sh
tracker sync devices remove c41e9a07     # the start of its ID, or its name
```

The device is named by the start of its ID or by its name, as `sync devices`
shows them. Before it asks for the phrase, the command says what will happen;
it reads the phrase from a hidden prompt, or with `--phrase-stdin` from
standard input, as joining does. Then:

- The removed device can no longer sync: the relay refuses it, and every device
  of the account rejects anything new it signs. The changes it sent stay. In a
  project that someone else owns and shares with you, what it signs still
  counts until the owner's device has synced; until then your other devices
  say that the project waits for its owner's device
  ([§10](#when-sharing-needs-attention)).
- Changes it had not sent are lost.
- **It keeps what it already has.** It still holds your tasks and the keys to
  read them. This version of Tracker does not change the keys, so whoever holds
  that device could still read changes written from now on, if they also get
  them from the relay or from a copy of the relay's data. A later version will
  change the keys when a device is removed.
- Every other device of the account must run this version of Tracker or later
  before the removal: an older version keeps accepting the removed device's
  changes if a relay serves them.

If the relay cannot be reached partway, the command says the removal is not
finished and exits 0; `tracker sync now` finishes it, and `sync devices`,
`sync status` and `doctor` list it until then. If it still waits after a sync,
run the command again with the phrase. A device cannot remove itself, a device
the relay holds more changes of than it accepts for a removal is refused with
exit code 4 (ask whoever runs the relay to raise
`TRACKER_SERVER_MAX_CUT_DIGESTS`), and removing a device that is already removed
says so and changes nothing.

On the removed device, the next sync stops with
`this device was removed from your account on <date>; its tasks stay here and
no longer sync`. When the daemon is the one that finds it, the next command
says it once, in its warning line; `sync status`, `sync devices` and `doctor`
go on saying it. Its tasks stay. To use it again, join the account again with
the phrase, `tracker sync enable --relay <origin> --join`: it becomes a new
device, with a new ID. What it had not sent before the removal stays on it
only. `tracker sync enable` without `--join` is refused there.

If you have no other device, join a new one with the phrase first, then remove
the lost one from it.

**Retiring a device you still have.** On the device itself:

```sh
tracker sync devices retire
```

It asks first; without a terminal, pass `--yes`. It sends what it has not sent,
then takes itself out of the account and turns sync off. Its tasks stay, and
joining again with the phrase later makes it a new device. If the account has
no device list yet, retiring is refused until one exists: creating it needs the
phrase once, so run `tracker sync enable --relay <origin> --join` on that device
first. A retired device keeps the keys to everything synced so far; if you are
not sure it was wiped, remove it from another device as well.

Removing a device does not help if someone has the recovery phrase: the phrase
is the account. Then start over with a new phrase ([Starting over](#starting-over)).

### What the relay can and cannot see

The relay, its operator, its backups and anyone on the network cannot read task
titles, notes, labels, project names or any other content, and cannot change,
swap or replay a change without your devices rejecting it.

The relay does see: that your account exists and which devices it has; how
changes are grouped (one stream per project, without names); when and how often
each device syncs; how many changes there are and how large each is; and the
network addresses it is reached from. It can refuse to serve data or delay it.
The [encryption specification](docs/sync-encryption.md#threat-model) has the details,
and [ARCHITECTURE.md](ARCHITECTURE.md#how-devices-sync-through-the-relay) shows how
devices and the relay interact.

A device, and anyone holding the phrase, can read everything synced to the
account, including its history. Sharing a project adds what
[§10](#what-other-people-can-see) describes.

### Recovery

| What happened | What to do |
| --- | --- |
| A device was wiped or replaced | Join again with the phrase. Everything synced before comes back. Changes that were never synced from the lost device are gone. |
| A device's database is damaged, or you want to rebuild it from its history | Restore it from a log export and join again (below). Its secrets are kept. |
| The phrase is lost, but a device still works | Synced data stays usable on that device, but no device can be added. Start over (below) to get a new phrase. |
| The phrase and every device are lost | The data cannot be recovered by anyone, including the relay's operator. |
| A device was lost or stolen | Remove it from another device with the phrase ([Removing or retiring a device](#removing-or-retiring-a-device)). It can no longer sync, but it keeps what was already synced, and this version does not change the keys it holds. |
| The phrase leaked | Start over (below). Whoever has the phrase can read everything synced to the account, and add devices. |
| The relay was restored from an older backup | Commands warn that the relay lost data. Run `tracker sync repair` on each device: it uploads everything that device has. |
| You want to use another relay | Run `tracker sync repair --relay <new origin>` on each device. A device switches only after the move succeeds. |

`tracker sync repair` registers the device, or the account, again if the relay
lost them (an invite code may be needed, the phrase is not), restores keyring
records the relay lost, pulls everything from the start and pushes every change
in the local history. Every step can be repeated, so an interrupted repair can
simply run again, and local history is never deleted. With `--relay <origin>` it
does the same against another relay and switches to it only when it succeeds;
it is the only way to move an enrolled store, and it restarts a running daemon.

With [shared projects](#10-sharing-a-project), everyone who shares a project
runs repair, in any order, and each repair prints what it did in each shared
project:

```text
repaired sync with https://relay.example
YouTube channel (YT):
  restored 2 roster entries
  uploaded 4 changes unchanged
  sealed 2 changes anew
  waits for Dana's repair: 2 changes
```

It names the roster entries (the project's list of people) it returned to the
relay, the devices it registered again, the changes it uploaded exactly as they
were signed, and, on the owner's devices only, the owner's own changes it
sealed anew; invitations not yet accepted that it posted again; a change held
here whose ID the relay holds from someone else ("displaced"), which stays here
unsent; a change this device can neither upload nor seal, with who signed it;
and the people whose changes and invitations wait until they run repair
themselves. A project that the relay holds nothing of that a member may restore
prints `waits for its owner's repair`, and nothing is uploaded for it; repair
then exits with code 5, and running it again after the owner's finishes it.

In a project that has removed someone, the owner's repair also puts back each
cut manifest (the list of changes that a removal closed) before its cut, and
sends again the key updates members may lack, even when the device that
removed someone is lost; a member's repair puts
back a cut manifest the relay lost. A member whose repair meets a removal the
owner has not restored, or not finished, waits for the owner's repair; the
owner's repair finishes a removal that was in progress. On a device of someone
who was removed, repair prints `you were removed from it; nothing to restore`
for the project, keeps its tasks and uploads nothing.

Repair first returns your account's device list, unchanged, and for each
device you removed, the list of its changes that count; it prints
`restored <n> entries of your account's device list` and
`restored the list of changes that count from your removed device <device>`.
It also returns what this device verified of the device lists of the people
you share projects with. The part after one of their removals waits for their
own repair (`the rest of Dana's device list waits for their own repair`), as
does a list whose account the relay lost (`the relay refuses entry 1 of Dana's
device list; it waits for their repair or the project owner's`); neither makes
repair fail. In a shared project, repair also puts back the list of changes
that count from a removed device of anyone in it
(`restored the list of changes that count from Dana's removed device <device>`).

Repair stops at your device list, with exit code 5 and before anything else,
when the relay keeps no device lists (whoever runs it must upgrade it), when
the relay holds an entry other than the one this device verified (as when a new
device joined the restored relay before an existing one repaired; tell whoever
runs the relay), or when this device lacks what the relay needs for a removal
(run repair on another device of the account). Until a device of the account
has repaired, a relay that lost a removal serves the removed device again, and
your devices go on refusing what it signs. What the removed device sent to the
relay in that time stays there, and your devices keep refusing it after repair.
After a relay restore, run repair on an existing device before joining a new
one.

#### Restoring a database from a log export

A log export holds every change ([§11](#export-and-import)), so a device can
rebuild its database from one, keep its sync secrets, and join its account
again. Here the device being restored is called alice, and another device on
the same account is called bob. On alice:

1. If the database still opens, send its last changes and export its history:

   ```sh
   tracker sync now
   tracker export --format log > ~/tracker-log.json
   ```

   Otherwise use your latest log export ([Backups](#backups)).
2. Stop the daemon: `tracker daemon stop`.
3. Move the database aside, not the whole data directory: keep `secrets/`
   where it is ([§8](#where-files-live)). On macOS:

   ```sh
   mkdir ~/tracker-old
   mv ~/Library/Application\ Support/tracker/tracker.sqlite3* ~/tracker-old/
   ```

4. Import the history into the new, empty database:
   `tracker import ~/tracker-log.json`.
5. Join the account again with the phrase:
   `tracker sync enable --relay <origin> --join`. Changes that reached the
   relay after the export come back now, and nothing already on the relay is
   sent again.
6. Run `tracker sync now` on alice and then on bob. Both should list the same
   tasks.

Alice joins as a new device, and its old device ID stays on the account,
unused; `tracker sync devices remove <old ID>` on alice takes it out. Once
alice works, delete `~/tracker-old`. Without sync, steps 1 to 4 are the whole restore.

#### Starting over

1. Sync every device you still trust, then run `tracker sync disable` on each.
2. On one of them, export the history and import it into a new, empty store:

   ```sh
   tracker export --format log > tracker-log.json
   TRACKER_HOME=~/tracker-new tracker import tracker-log.json
   ```

3. Enroll the new store as a new account, with a new phrase:
   `TRACKER_HOME=~/tracker-new tracker sync enable --relay <origin>`. Use the new
   store from now on, by moving it into place or keeping `TRACKER_HOME` set.
4. On each other device, start an empty store and join with the new phrase.
5. The relay keeps the old account's encrypted data; there is no command to
   delete an account yet.

History is kept, but whoever has the old phrase or a stolen device can still
read everything synced to the old account before the change.

## 10. Sharing a project

You can share one of your projects with another person. Both of you then read
and edit its tasks, on all of your devices, and work offline as before. Your
other projects stay yours alone. The person who shares a project is its
**owner**; the people they invite are its **members**. Each change in the
project's history names the person who made it ([§4](#history)).

### Before you share

- **Upgrade every device first**, yours and theirs. An older version of
  Tracker on any of them stops syncing a shared project until it is upgraded.
  `tracker share id` and `tracker share invite` remind you.
- Both people need sync enabled ([§9](#9-syncing-your-devices)) **with the
  same relay**, and the relay must support sharing; if it does not, sharing
  commands fail with exit code 5 and say that it must be upgraded.
- Set the name the people of your shared projects see:

  ```sh
  tracker config set name "Dana"
  ```

  It has 1 to 50 characters on one line, with the rules for names in
  [§4](#4-working-with-tasks), and it travels only inside the projects you share
  and the invitations you send. Changing it later changes
  it in those projects too.

### Inviting someone

People are named by a **share code**, which the person you invite gives you.
It is public: it lets others invite them, nothing more.

```sh
# Dana, once:
tracker share id
#   Your share code (public; send it to the person inviting you):
#
#     tracker-share-1-4k2m9-...-x7q

# Ray, who owns the project:
tracker share invite youtube tracker-share-1-4k2m9-...-x7q
#   Invited tracker-share-1-4k2m9-a7c3d… to YouTube channel (YT).
#   They will be able to read the whole project, including its history.
#   tracker share remove withdraws an invitation.
```

The person must have run `tracker share id` with this relay; otherwise
`share invite` fails with exit code 3 and changes nothing. Inviting someone
again sends the invitation again, as after they declined it or it was lost.
Only the owner can invite. The Inbox cannot be shared; move its tasks to
another project first. Archived projects can be shared.

### Answering an invitation

```sh
tracker share invites
#   1  YouTube channel, from Ray (names not verified)
#      sender: tracker-share-1-9d0c1-...-b2f
tracker share accept 1 --from tracker-share-1-9d0c1-...-b2f
#   Joined YouTube channel as YT. 143 tasks.
#   Shared by Ray (tracker-share-1-9d0c1-...-b2f).
```

**Check who sent it.** Anyone who knows your share code can send you an
invitation under any project or owner name, so the names an invitation shows
are only what its sender claims. `share invites` always shows the sender's
full share code. Ask the person who invited you for their own share code by
another channel you trust, such as a call, and give it with `--from`: the
invitation is accepted only if it comes from that code. Without `--from`,
`accept` refuses with exit code 2 and shows the sender's code, unless the
sender already owns a project you joined. `--unverified` accepts without the
check. So two people who share exchange codes both ways.

Accepting brings the whole project and its history to this device, and your
other devices get it at their next sync.

**When its key is taken here.** If one of your projects already uses the
owner's project key, or used it before, the shared project gets another key
on this device, derived from its name as new keys are. `share accept` says so,
and its tasks are named by it here:

```text
Joined YouTube channel as YC. 143 tasks.
YT is taken here, so its tasks are named YC-1, YC-2 and so on in this store; change that with tracker share alias YC <key>.
```

This **alias** is yours alone: it is never sent, and the others still see
`YT-12`. The owner's key still finds the project and its tasks wherever no
project shown here takes it: `YT-12` means your own project's task 12 if it
has one, and the shared one's otherwise. `tracker share alias YC` prints the
alias, and `tracker share alias YC TUBE` changes it; `project list` shows the
owner's key after the name. A project that arrives with a taken key later, as
on another of your devices or after its owner changes the key, gets an alias
at the next sync.

`tracker share decline 1` declines an invitation. Its sender still sees it
as not accepted.

The numbers are those `share invites` shows. When a number is not on this
device yet, as for an invitation that arrived after you last ran
`share invites` here, `accept` and `decline` look for new invitations first.
If the relay cannot be reached then, they change nothing and exit with code
5; run `tracker share invites` once it can. `share invites` also lists the invitations you sent that are
not accepted yet.

### Working together

Tasks of a shared project work like any other. Assign them to each other by
name, `me` or a share code prefix ([§4](#assigning)), and `tracker next` shows
your tasks and unassigned ones:

```sh
tracker assign YT-12 dana
tracker add "Cut the trailer" --project youtube --for dana
tracker next --everyone
```

Only the owner can change the project itself: rename it, archive it, or change
its ranking mode or key. In a project shared with you these commands fail with
exit code 4, name the owner, and change nothing; the terminal UI says the same
instead of asking for a new value. To name its tasks by another key on this
device only, give it an alias with `tracker share alias` (above).

`tracker share members youtube` lists the project's people: the owner, who has
not accepted yet, who left, and who was removed. Like the people that lists and `assign` name,
it reads only your store, as this device last synced: it never contacts the
relay or waits for a sync. `tracker sync now`, or the sync daemon, brings in
whoever accepted since. With `--json`, `project` and `project list` say of each
project whether it is `shared`, your `role` (`owner` or `member`) and how many
`people` its roster lists, you included.

```text
Ray (me, owner)  tracker-share-1-9d0c1-a2b3c…  owner
Dana             tracker-share-1-4k2m9-a7c3d…  accepted
(no name yet)    tracker-share-1-p5r7t-k3m8n…  invited, not accepted
Lee              tracker-share-1-x2w4q-b6n8m…  removed
```

### Leaving

```sh
tracker share leave youtube    # a member only
tracker share rejoin youtube
```

`share leave` stops syncing the project on all of your devices. Its tasks stay
in your store, left out of `next` and `list` unless you name the project with
`--project`; `project list` marks it `[left]`. In the terminal UI, *All
projects* leaves them out too, and the project, marked `[left]`, shows them
when you select it. Changes you make to it wait
until you rejoin. Leaving revokes nothing: you stay among the project's people,
and `share rejoin` needs no new invitation.

### Removing a person

The owner can remove a person from the project, and withdraw an invitation
that was not accepted the same way. Name the person as `share members` shows
them: by name, or by a share code prefix for someone who has no name yet.

```sh
tracker share remove youtube dana
#   Removed Dana from YouTube channel (YT).
#   Dana keeps what they already received, and can read nothing written from now on.
#   2 open tasks that were assigned to Dana are now unassigned.
#   Sent the project's new key to 1 person.
```

The project gets a new key, sent to everyone else in it, so nothing written
from now on reaches the removed person. They keep what their devices already
received, history included: removing someone cannot take that back. Their
pending, active and waiting tasks become unassigned; done and cancelled ones
keep them as assignee, so the history stays accurate. Their earlier changes
stay in the project and in everyone's activity log, which says "removed Dana
from the project". A task cannot be assigned to a removed person. If a device
that had not synced the removal yet assigned one to them, it stays assigned
until you unassign it. Inviting them again later works as any invitation.

On the removed person's devices, the next command after a sync says once:

```text
warning: you were removed from YouTube channel by Ray; its tasks stay on this device and no longer sync
```

It also says how many changes made there were never sent; they stay on that
device only. The project stays in their store, left out of `next` and `list`
unless they name it with `--project`; `project list` marks it `[removed]`, and
the terminal UI shows it as it shows a project they left.

Removing needs the relay to support it; if it does not, `share remove` fails
with exit code 5 and changes nothing. **Everyone in the project must upgrade
first**, on all of their devices: an older version of Tracker stops syncing
the project after a removal until it is upgraded. `share remove` reminds you.
The relay also limits how many changes a project may have gathered since it
was shared, or since someone was last removed; above it, `share remove` fails
with exit code 4 and names the setting that whoever runs the relay can raise.

If the relay cannot be reached partway, `share remove` says the removal is
not finished, and whether the person can still read the project until it is.
The next sync finishes it, on any of your devices once it got far enough;
until then every command's warning line and `tracker doctor` say it. While a
removal from the project that was begun, on this or another of your devices,
is not finished, `share remove` refuses to remove anyone else, with exit code
4, and names the person whose removal is unfinished; run `tracker sync now` to
finish it, then try again. Naming the person whose removal is unfinished
finishes it, and `share remove` says they were already removed. The other people's devices need
nothing done: they pick up the new key at their next sync, and a project that
waits for it or for your device to finish shows in their `tracker doctor`.

### What other people can see

The people of a shared project read everything in it, including its whole
history from before they joined, everyone's names and share codes, and who made
and who uploaded each change, and when. They see nothing of your other projects.
Notes travel with their tasks, so a note captured from code, as the Neovim
plugin does, shows its file path and permalink to them. The relay sees which
accounts share each project, but no task, project name or person's name, and
your alias for a project never leaves your device. [PRIVACY.md](PRIVACY.md#who-can-see-what)
has the details, and [SECURITY.md](SECURITY.md#sharing-a-project-with-another-person)
says what a member can and cannot do.

### Not possible in this version

- Sharing with someone whose account is on another relay. While a store holds
  a shared project, `tracker sync repair --relay` refuses to move it, with
  exit code 4, and names the projects.
- Inviting and accepting in the terminal UI, which shows shared projects and
  lets you assign.

### If something is lost

A shared project lives on every member's devices and on the relay, so losing
one of them loses little. Two things cannot be replaced:

- The **owner's recovery phrase**. Only devices of the owner's account can
  change who the project's people are, and the phrase is what makes a device
  one of them.
- The **owner's keys**, which exist only on the relay and on the owner's
  devices. If the relay loses its data while the owner has no device left,
  the phrase alone does not bring the project back.

| What was lost | What happens to the shared project | What to do |
| --- | --- | --- |
| One of your devices, as owner or member | Nothing for the others; they keep syncing | Join a new device with your phrase ([§9](#recovery)). Your shared projects come back with the rest |
| All of the owner's devices; the owner has the phrase | Everyone else keeps reading and editing. Nobody can be invited or removed until the owner is back | The owner joins a new device with the phrase |
| The owner's phrase; one of the owner's devices still works | Nothing changes while that device works | Keep that device safe and backed up. Starting over ([§9](#recovery)) makes a new account, which does not own the project |
| The owner's phrase and all of the owner's devices | Everyone else keeps reading and editing what they have. The project's people can never change again | Nothing can restore the owner |
| The relay's data; the owner still has a device | Sync stops for the project until it is repaired | Everyone runs `tracker sync repair`, the owner first ([§9](#recovery)) |
| The relay's data and all of the owner's devices, even if the owner has the phrase | The project can never sync again. The phrase makes an empty account with the same share code, and the owner's own projects are lost too. Everyone else keeps what their devices hold; their repair waits for the owner for good, and their new changes stay on their devices | Nothing restores the project. Each member keeps their copy |

If you own a shared project that others depend on:

- Keep the recovery phrase where you would keep any document you cannot
  replace, such as a password manager.
- Sync a second device, and keep at least one working. A lost device then
  costs you nothing, and you can act as owner without first setting up a new
  machine. The relay holds the only other copy of your keys: if it loses its
  data while you have no device, your projects, shared or not, cannot be
  recovered.
- Changes that a lost device never synced are gone, as for any project.

### When sharing needs attention

Every `share` command takes `--json` and never prompts. They fail with these
exit codes ([§12](#output-errors-and-exit-codes)):

| Code | Examples |
| --- | --- |
| 2 | Sync is not enabled; no name is set; not a share code, or your own; `accept` without `--from` from an unknown sender |
| 3 | No such project, invitation or person among the project's people; no account with that share code on this relay |
| 4 | Sharing the Inbox; inviting to, removing people from, renaming, archiving, or changing the ranking mode or key of a project someone else owns; an invitation from another code than `--from`, or one that cannot be accepted; leaving your own project; removing yourself; a removal while another from the project, begun on this or another of your devices, is not finished; a project with more changes than the relay accepts for a removal |
| 5 | The relay cannot be reached, does not support sharing or removing people, or is at fault |

Every command's warning line ([§9](#when-sync-needs-attention)) also says
when an invitation waits for an answer, and when a project shared with you
does not show your name yet, as after `share accept` was interrupted; the next
sync, `tracker sync now` or the daemon's, says it once a name is set. It also
says when a removal you started is not finished, and, once, that you were
removed from a project. A
problem with a project's people list on the relay, and records from a newer
version of Tracker, show as `warning: sync is failing`. So does a change
to a shared project that only its owner may make, such as one an older version
of Tracker let you write: it is never sent, and shows on this device only. The
warning says so once, and the next sync clears it. Ask the owner to make the
change; their newer value then replaces yours here. A project shared with you
that waits for its owner's new key after a removal, or for the owner's device
to finish one, is not a failure: the warning says what it waits for,
`tracker sync status` shows it as `waiting:`, and `tracker doctor` warns; it
syncs again by itself once the owner's device has synced.

After you [remove one of your devices](#removing-or-retiring-a-device), each
project that someone else owns and shares with you waits for its owner's
device: until that device has synced, the project still accepts changes
signed by the one you removed. This is not a failure either. The warning line
says `<project> waits for its owner's device, after you removed <device>`,
`tracker sync status` shows it as `waiting:`, and `tracker doctor` warns, until
the owner's device has synced. In a project you own, your device does the same
at its next sync for your removed devices and for those of the people you
share it with; until then `tracker doctor` warns. If a removed device signed
more changes in the project than the relay accepts, the warning line shows it
as `warning: sync is failing` and names `TRACKER_SERVER_MAX_CUT_DIGESTS`, which
whoever runs the relay can raise. If the project's changes kept arriving
while your device did this, as when the relay is slow to deliver them, the
warning line says that it did not finish, and the next sync tries again; the
rest of the sync is not affected. A relay that does not serve the list of
which changes of a removed device count in a project stops that project:
`tracker sync now` fails with `sync failed for <project>` and exit code 5, and
asks you to tell whoever runs the relay.

## 11. Your data

### Export and import

```sh
tracker export > tracker-state.json               # current state
tracker export --format log > tracker-log.json    # the full history of changes
tracker import tracker-log.json                   # into an empty store only
```

A **state** export holds every project, task and dependency as they are now,
including recurrence links, dropped dependencies, the keys and numbers that
projects and tasks had before, which project is the Inbox, and your person ID.
A **log** export holds every change ever made, so importing it rebuilds the
store exactly, history included. Both formats are documented by JSON schemas
([JSON schemas](docs/json-schema.md)). `import` refuses a store that already has
data, though repeating the same import changes nothing; point `TRACKER_HOME` at a new directory to import into a separate store.

Importing a state export records new changes, made by the importing store's
person, that give every project and task what it had: its ID, its name (`TRK-12`
names the same task, and names with an earlier key or number still work), its
status, order and links, and its original created, started and completed
times. The next task added to a project gets the next number that no task has
had. Projects you owned and tasks assigned to you stay yours, even when the
importing store's person ID is not the one you exported with; a store with no
person yet continues as the person who exported. A task assigned to someone
else keeps that person, with a warning, since a state export does not hold the
people of shared projects. It also leaves out the history of changes, so
`tracker activity` starts at the import and shows you as the one who made
everything, and sharing, local project aliases, sync and devices.

To check a state import before you rely on it, import into a new directory and
compare: a state export of the new store is the same as the first, except for
`exported_by`, and for owners and assignees, which name the new store's person
where they named yours. In a checkout of the repository,
`just compare-stores <directory> <new directory>` compares the stores in two
`TRACKER_HOME` directories this way, and changes neither.

`import` and `admin rebuild` warn about changes that were kept but skipped,
because their kind, version or contents are not usable by this version.

### Backups

The simplest backup is a log export, which any later version can import. To
copy the database itself, stop the daemon first (`tracker daemon stop`) and copy
the whole data directory ([§8](#where-files-live)). Never edit the database
directly.

### Rebuilding

`tracker admin rebuild` rebuilds the database's derived tables from the history
of changes. It is safe to run, and rarely needed.

## 12. Scripting and AI agents

### JSON output

`--json`, before or after the command, prints versioned JSON on stdout:

```sh
tracker --json add "Read the JSON schema"
tracker --json next --explain
```

Every result has a `schema_version` and a `result` with a `kind` and its
`data`. JSON contains full IDs, task names and UTC times in milliseconds. The
[JSON schema reference](docs/json-schema.md) describes every kind.

### Output, errors and exit codes

Text output is for people, but `add` always prints `added <name>` with the
name as the second word, and any details after it in parentheses. For anything
more, use `--json`.

Titles, notes, labels and names can come from other people and devices, so
text output, warnings and errors show control characters (a tab excepted)
and characters that reverse the text direction as escapes such as `\u{1b}`;
a title with a newline stays on its line. Notes keep their lines. `--json`
and `export` give every value exactly as written.

Results go to stdout, and warnings to stderr, so `--json` output stays valid
when there are warnings. Errors are printed to stderr as `error: <message>`;
when the input itself is invalid, the command's usage follows. Commands never
prompt, so a script is never stuck waiting.

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Other error; `doctor` found a problem |
| 2 | Usage or invalid input |
| 3 | Task, project, person or invitation not found |
| 4 | Conflict, such as a transition that is not allowed, an ambiguous name or person, or a sharing refusal ([§10](#when-sharing-needs-attention)) |
| 5 | Sync failed, including an unreachable relay |
| 141 | The reader of the output stopped early, as `head` does; not an error |

### Neovim

The Neovim plugin in [`editors/nvim`](editors/nvim/README.md) adds, lists,
finds, views, starts and finishes tasks from the editor, through the installed
`tracker`: `:Tracker`, `<leader>T` keymaps, and the task name under the cursor
as the default task. See its README to install it, then `:help tracker`.

### The agent skill

`skills/tracker/SKILL.md` teaches AI coding agents to use Tracker: the
commands, the rules above, and how to record work. Point your agent at it, or
install it as a skill where your agent supports them.

## 13. The terminal UI

`tracker tui`, or the `tracker-tui` command installed beside `tracker`, opens a
full-screen view of the same store. Everything in it is also a command, with
the same rules and messages: use whichever you prefer, even both at once. A
change made by a command, another TUI or sync shows up within a second.

```text
┌ [1] Projects ──────┐┌ [3] Next: mine and unassigned ─┐┌ [4] INBOX-1 ─────────┐
│▸ All projects 3    ││  INBOX-1 Inbox Write the report││Write the report      │
│  Inbox 2           ││  WOR-1   Work  Plan the release││Status: pending       │
│  Work [shared] 1   ││                                ││Priority: high        │
└────────────────────┘│                                ││Why here              │
┌ [2] Views ─────────┐│                                ││  Priority: high (300)│
│▸ Next              ││                                ││                      │
│  Mine              ││                                ││                      │
│  All               ││                                ││                      │
└────────────────────┘└────────────────────────────────┘└──────────────────────┘
a add  s start  d done  w wait  c cancel  o reopen  @ assign  h/l column  + zoom
```

- **Projects** (pane 1): *All projects*, then each project with its open
  tasks. Moving onto a project shows its tasks. A shared project is marked
  `[shared]`.
- **Views** (pane 2, below Projects): moving onto a view shows it. *Next* is
  `tracker next`: your tasks and unassigned ones, or with `E` everyone's,
  as `--everyone`; the list's title says which. *Mine* is every open task
  assigned to you, waiting ones too, in the order of `tracker list --for
  me`; it is empty until something is assigned to you. *All* is
  `tracker list`.
- **Tasks** (pane 3): the list. Each row starts with the task's state, so
  it shows without colour too: `●` active, `○` waiting, `!` blocked, `✓`
  done, `×` cancelled, and nothing for pending. Under All projects it shows
  each task's project. An assigned task ends with its person, as `@me` or
  `@Dana`, where `next` would name them ([§4](#assigning)).
- **Detail** (pane 4): what `tracker view` shows, including `Created by:`
  and `Assigned to:` where `view` shows them, and in Next why the task ranks
  where it does. A blocker someone has names them, as `next` does.

It opens on the project `tracker add` would use in that directory (a
`.tracker.toml`, then `default_project`), or on All projects when neither is
set. Quick add under All projects puts the task where `tracker add` without
`--project` would. The terminal must be at least 100×24; below that the TUI
shows only the size it needs. It needs a terminal, so scripts should use the
commands.

Colours come from the terminal's own palette. `tracker config set tui_theme
light` (or `dark`) picks colours that read well on that background; the
default, `auto`, follows `COLORFGBG` where the terminal sets it.
`tui_colors` changes single colours, such as
`tracker config set tui_colors active=cyan` ([§8](#settings)). `NO_COLOR`
turns colour off whatever these say.

### Keys

The keys follow lazygit's. `?` shows them for the column you are in, and `x`
lists every action available there.

| Key | Does |
| --- | --- |
| `h` `l`, `Tab` `Shift-Tab`, `1` `2` `3` `4` | Change pane |
| `j` `k`, `g` `G` | Move; top, bottom |
| `Enter`, `Esc` | Drill in, back (`Esc` also closes a pop-up or a search) |
| `a` | Add a task: type the title, `Enter` |
| `A` | Add a task with every field |
| `e` | Edit the task; only changed fields are saved |
| `s` `d` `w` `c` `o` | Start, done, wait, cancel (asks first), reopen |
| `D` | Dependencies: `a` adds a blocker, `x` removes one |
| `@` | Assign the task: pick one of the project's people (you first) or *unassigned* |
| `E` | Next shows everyone's tasks, or again yours and unassigned ones |
| `m` | Move the task to another project (asks first; it gets a new name) |
| `J` `K` | Move the task down or up, in a project with explicit ranking |
| `/` | Find in titles and notes, as `tracker find` |
| `f` | Filters (label, status, due, priority) and sort; Next and Mine use only the label |
| `+` | Zoom the column to the whole screen |
| `x` | Every action here, and export |
| `q` | Quit |

In the projects column: `n` new project, `r` rename, `K` change key, `R`
ranking mode, `X` archive (asks first), `.` show archived projects, and `m`
moves every open task in the project. In forms, `Tab` moves between fields,
`Enter` saves, and `Enter` on *Notes* opens `$EDITOR`. The last field,
*Assigned to*, offers the same people as `@`: change it with `←` `→` or
`Space`. A project with only you has no such field, unless the task is
assigned to someone else; `@` still assigns. People are named as the commands name them ([§4](#assigning)). The
mouse selects and scrolls too.

**Capture and finish** takes 3 keystrokes plus the title: `a`, the title,
`Enter`, then `d` on the new task, which quick add selects.

On an empty store the TUI first offers to start fresh or to import an export
([§11](#export-and-import)). The action menu can export state or the full log
to a new file.

## 14. Reference

### Commands

| Command | Does |
| --- | --- |
| `add <title>` | Add a task ([§4](#adding)) |
| `done`, `start`, `wait`, `cancel`, `reopen <task>` | Change a task's status ([§4](#status)) |
| `edit <task>` | Change a task's fields |
| `view <task>` | Show everything about a task |
| `activity [<task> \| --project <project>]` | Who changed what and when, with replaced values ([§4](#history)) |
| `next` | Open tasks in rank order, mine and unassigned; `--explain` shows why |
| `list` | Tasks with filters and sorting |
| `find <text>` | Search titles and notes |
| `labels` | Labels and how many tasks have each |
| `move` | Move open tasks to another project ([§5](#moving-tasks)) |
| `assign <task>... <person>`, `unassign <task>...` | Who a task is assigned to ([§4](#assigning)) |
| `dep add\|list\|remove` | Dependencies ([§6](#6-dependencies)) |
| `project` | The project `add` would use here ([§5](#a-project-per-directory)) |
| `project list\|add\|key\|rename\|archive\|ranking` | Projects ([§5](#5-projects)) |
| `config show\|get\|set\|edit\|path` | Settings ([§8](#8-configuration-and-files)) |
| `doctor [--offline] [--redact]` | Check the installation, sync and sharing ([§8](#checking-the-installation)) |
| `sync enable\|now\|status\|devices\|accept\|repair\|disable` | Sync ([§9](#9-syncing-your-devices)) |
| `daemon start\|stop\|restart\|status\|install` | The sync daemon ([§9](#the-daemon)) |
| `share id\|invite\|invites\|accept\|decline\|members\|leave\|rejoin\|alias` | Sharing a project ([§10](#10-sharing-a-project)) |
| `export`, `import <path>` | Your data ([§11](#11-your-data)) |
| `tui` | The terminal UI, also installed as `tracker-tui` ([§13](#13-the-terminal-ui)) |
| `admin rebuild` | Rebuild derived tables |
| `completions bash\|zsh\|fish` | Shell completions |
| `version` | Version and commit |

Global options: `--json` for JSON output, `--no-pager` to skip the pager.

### Files

| File | Where |
| --- | --- |
| `config.toml` | The config directory ([§8](#where-files-live)) |
| `tracker.sqlite3` | The data directory |
| `secrets/` | The data directory, when keys are kept in a file |
| `daemon.log` | The data directory |
