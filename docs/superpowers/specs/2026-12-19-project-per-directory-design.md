# A project per directory, and a session project in Neovim: design

**Date:** 2026-12-19  
**Status:** Approved by the owner, 2026-12-19, with the plugin's help text.

## Intent

The owner works on several code projects, each with its own Tracker project.
`default_project` in the config file is global: while it is `texeron`, a task
added from Neovim in `~/src/tracker` goes to `texeron`. Changing it would
surprise other terminals. The owner wants the project to follow the directory
they are working in, and, in Neovim, a way to see and switch projects for the
current session, without changing the config file.

## Goals

- A `.tracker.toml` file in a directory names the project for commands run in
  that directory or below it: in a shell, from Neovim, or from an agent.
- It is clear which project is in effect and where it came from.
- In the Neovim plugin, `:Tracker project` shows the projects and the one in
  effect, and sets a project for the current Neovim session only.

## Non-goals

- Other settings in the file (date format, relay, and so on).
- Syncing the file, or creating it from the CLI (`tracker project here` could
  come later).
- Changing the config file from Neovim.

## Anti-goals

- A project that changes without the user being able to tell why.
- A file found in a cloned repository doing anything but name a project in the
  user's own store.

## Approaches

| Option | What it trades off | Decision |
| --- | --- | --- |
| **A. `.tracker.toml` in the repository, found by walking up from the working directory** | Works in every tool with no setup, the same way as `mise.toml`; lives in the repository (commit it, or ignore it). | **Chosen** by the owner. |
| B. Directory-to-project mappings in Tracker's config | Nothing in repositories; the mappings are per machine and tied to paths. | Not chosen. |
| C. A `TRACKER_PROJECT` environment variable | Smallest change, and mise's `[env]` makes it per directory; depends on the environment being loaded, and otherwise falls back silently. | Not chosen; could be added later. |

The Neovim session project is added on top of A, also chosen by the owner.

## Decided

### The file

- **Name:** `.tracker.toml`.
- **Contents:** one key, `project = "<name, key or ID>"`, as `--project` takes.
  Unknown keys or invalid TOML are an error that names the file.
- **Finding it:** from the working directory up to the filesystem root; the
  nearest file wins, and files are not merged.

### Which project a command uses

1. `--project`
2. `project` in the nearest `.tracker.toml`
3. `default_project` in the config file
4. The Inbox, for `add` (unchanged)

The file counts as a default project everywhere `default_project` does: `add`
uses it, and `next`, `list`, `find` and `labels` show only its tasks unless
given `--all-projects`. `tracker project list` marks it as the default.

If the project it names does not exist, the command fails:
`the project "<value>" set in <path> was not found; pass --project, or change that file`.

### Seeing where the project comes from

`tracker config path` adds the file it found:

```text
config: /Users/ray/.config/tracker/config.toml
database: /Users/ray/.local/share/tracker/tracker.sqlite3
project file: /Users/ray/src/tracker/.tracker.toml (project tracker)
```

With JSON, `result.data` gains `project_file` and `project`, both left out
when no file applies (an additive change; schema_version stays 1).

### This repository

`.tracker.toml` goes in the repository's `.gitignore`, not in a commit: the
project names are those of each person's own store, and a contributor without
a `tracker` project would get errors. The owner creates their own file.

### The Neovim plugin

- **Working directory:** commands run in Neovim's current directory for the
  window, so `:lcd` and `:tcd` count. (Builder's call: Neovim already changes
  its process directory to the window's, so no explicit `cwd` is passed; a
  test guards it.)
- **A session project name is not checked** when set (builder's call): the
  next command that uses it reports an unknown project, as the CLI words it.
- **`:Tracker project [name]`:**
  - With a name, sets the session project.
  - Without, opens a picker over `tracker --json project list`: each line
    shows the key, name and open tasks, and marks the default and the session
    project. The first line is "No session project", which clears it.
  - Notifies `project <name> for this Neovim session`, or
    `no session project: using <default> from <where>`.
- **Effect:** `add`, `next` and `find` pass `--project <name>` while a session
  project is set. `view`, `start` and `done` take task names, which already
  name their project.
- **Showing it:** picker titles include the project, such as
  `Tracker: next (tracker)`.
- **Keymap:** `<leader>Tp`.
- **`:Tracker config`** shows the project file through `tracker config path`,
  and `:checkhealth tracker` reports it.
- **No session project is remembered** between Neovim sessions.

### Docs

`USER_GUIDE.md` (projects and configuration sections), `skills/tracker/SKILL.md`
(agents keep passing `--project`, which wins over the file), the generated
JSON schemas, `:help tracker` and the plugin README.

### Tasks

Two tasks: the CLI part, then the plugin part, which depends on it.

## Left to the builder

- Where the lookup lives in the CLI (next to the config loading is natural),
  and how tests set the working directory.
- The exact text of the project picker's lines.

## Builder check (self-review)

- *Does the daemon read the file?* No: it does not add tasks or choose
  projects, and its working directory is not the user's.
- *What about commands given a task name, such as `view TRK-12`?* Unaffected:
  the name says the project.
- *Symlinked directories?* The walk uses the working directory as the process
  sees it; no special handling.
- *Is a file in a cloned repository a risk?* It can only choose among the
  user's own projects, and a missing one is an error, not a new project.
