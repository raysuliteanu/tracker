# Tracker TUI (M3): design

**Date:** 2026-12-19  
**Status:** Approved by the owner, 2026-12-19.  
**Task:** TRK-58 (M3). Work is tracked as `m3` tasks in the `tracker` project,
not as a checklist here.

## Intent

The TUI is an alternative to the CLI for managing tasks: for people who prefer
working on a screen to typing commands. It is not a power tool with features
of its own. Whatever the TUI can do, the CLI can do too, with the same rules,
messages and formats. It reads and writes the same store, and changes made by
the CLI, the Neovim plugin or sync appear in it without a restart (PRD §12.2).

To share code honestly between the two front ends, the CLI's private
application layer moves into a library first.

## Goals

- `tracker tui`, or the `tracker-tui` command, opens a keyboard-driven, three-column screen: projects and
  views, a task list, the selected task's details.
- Every task-management workflow from M0 and M1 is possible:
  - capture (quick line and full form);
  - status changes: start, done, wait, cancel, reopen;
  - next (ranked, with the explanation), list, find and view, with the
    CLI's filters (label, status, due) and sorts (`--sort`, `--reverse`),
    and the labels in use (`tracker labels`);
  - edit: title, due, priority, labels, notes, recurrence, and position
    (reordering tasks in a project that uses explicit ranking);
  - dependencies: add, remove, and list (including dropped ones);
  - move one task, or every open task from a project (`--all-from`);
  - projects: add, rename, change key, archive, ranking mode, switching,
    and showing archived projects;
  - import (first run only) and export.
- Outside changes appear within about a second.
- "Keystrokes to capture and finish" (PRD §13) is measurable and documented.
- The CLI and TUI share one application library; the CLI's behaviour and
  output do not change.

## Non-goals (M3)

- `config`, `sync`, `daemon`, `admin` and `completions` in the TUI.
- Importing into a store that has data (merge import). Possible later as an
  `enhancement`.
- Configurable keys and colour themes. Possible later as `enhancement`s.
- Running the sync loop inside the TUI (architecture §8.5 allows it). Writes
  still wake the daemon, as CLI writes do.
- Undo. The CLI has none.
- Inline capture syntax such as `fix login due:3d +bug`.

## Anti-goals

- Any rule, parser or message that exists only in the TUI.
- A screen that shows stale data after another process changed the store.
- A refactor that changes CLI output, exit codes or JSON.
- Holding the store's write lock while waiting for the user (a form, an
  editor, a confirmation).

## Constraints

- Architecture §2–3: thin front ends over `tracker-core` and `tracker-store`;
  ratatui and crossterm for the TUI.
- Store: SQLite WAL with short transactions; change detection by polling
  `Store::data_version()` (architecture §5.3, §12).
- Crate dependency rules in architecture §4.1, enforced by
  `scripts/check-crate-deps`. Today they say front ends never depend on each
  other; this design changes that rule (see "Crates").
- `tracker-cli` builds without the `sync` feature (`just` checks it); the new
  crates must too.
- One binary: `cargo install` and the release archives (ADRs 0002, 0011) stay
  as they are.

## Approaches

### Where the shared code lives

| Option | Trade-off | Decision |
| --- | --- | --- |
| **A. New `tracker-app` crate** used by the CLI and TUI | Clean boundary that returns data and typed errors; a large refactor of `app.rs` first, covered by the existing CLI tests. | **Chosen** by the owner. |
| B. Make `tracker-cli`'s library public; the TUI depends on it | Less churn; the TUI pulls in clap, the pager and output formatting, and the boundary drifts. | Rejected. |
| C. TUI runs `tracker --json`, as the Neovim plugin does | No refactor; a process per poll and per action, and no shared types. | Ruled out. |

### How it ships

| Option | Trade-off | Decision |
| --- | --- | --- |
| **A. `tracker tui` subcommand**, from a `tracker-tui` library crate behind a default-on `tui` feature | One binary, so the CLI and TUI can never be different versions opening one store; adds ratatui and crossterm to default builds. | **Chosen** by the owner. |
| B. Separate `tracker-tui` binary | Smaller CLI-only binary; two things to install and release, and version skew on one store (a newer build can upgrade the schema past an older one). | Rejected. |

### The `tracker-tui` command

The owner wants `tracker-tui` to do the same as `tracker tui`.

| Option | Trade-off | Decision |
| --- | --- | --- |
| **A second binary target, `tracker-tui`, in `tracker-cli`** | Every install path (`cargo install`, binstall, release archives) already ships all of a crate's binaries; built together, so no skew. A few MB more on disk. | **Chosen** by the owner. |
| Symlink to `tracker`, dispatching on the program name | Smallest; `cargo install` cannot make symlinks, so every install path needs its own step. | Rejected. |
| Shell function from `tracker completions` | zsh loads completion files only on Tab, so the function would not exist; other shells need setup. | Rejected. |

### Capture

| Option | Trade-off | Decision |
| --- | --- | --- |
| **Quick line (`a`), full form (`A`)** | Few keystrokes; no new syntax. | **Chosen** by the owner. |
| Inline syntax in the quick line | Faster for experts; a new mini-language the CLI would also need. | Rejected for M3. |

### Layout

The owner compared list-and-detail (two columns), projects-list-detail (three
columns) and a full-width list with a detail screen, and chose **three
columns**. lazygit is the reference for keys and colour.

## Design

### Crates

```
tracker-app   application layer: store context and write path, name and
              project lookup, date/priority/recurrence parsing, config
              (what front ends need, such as the date format), import/export,
              a hook the binary sets to wake the daemon after a write.
              Depends on core and store.
tracker-tui   ratatui front end. Library with one entry point, run().
              Depends on app, core, store.
tracker-cli   the `tracker` binary, and a `tracker-tui` binary whose main
              only calls tracker_tui::run() (`required-features = ["tui"]`).
               Depends on app, core, store, sync
              (optional), tui (optional, `tui` feature, default on).
```

- *Builder-check call:* `tracker-app` takes only what front ends share.
  `sync`, `daemon`, `config` editing, `admin` and `completions` stay in
  `tracker-cli`; the binary wakes the daemon through the after-write hook
  (ADR 0012).
- `tracker-app` returns plain data and typed errors (`thiserror`). It never
  prints, opens a pager or reads the terminal. Opening `$EDITOR` for notes is
  a front-end concern.
- Moving code out of `tracker-cli` keeps CLI output byte-for-byte the same;
  the existing CLI tests and snapshots are the check.
- The rule "front ends never depend on each other" becomes: `tracker-tui` and
  `tracker-cli` never depend on each other, except that the `tracker` binary
  hosts `tracker-tui`. `tracker-tui` never depends on `tracker-cli`. Record
  this in an ADR, update architecture §4.1 and `scripts/check-crate-deps`, and
  add a no-`tui` build check like the no-`sync` one.

### Starting

- `tracker tui` opens on the project the CLI would use in that directory
  (`.tracker.toml`, then `default_project`), selected in the projects column,
  with the Next view. With neither set it opens on **All projects**, as
  `tracker next` covers every project then.
- If the store is empty, a first-run screen offers "start fresh" or "import
  from a file" (state or log export, as `tracker import`). Once the store has
  data, import is not offered. Export (state or full log, to a path the user
  types) is in the action menu at any time.
- `tracker-tui` takes no arguments beyond `--help` and `--version`, and
  behaves exactly like `tracker tui`.
- Not a terminal (stdout or stdin redirected): fail with a clear message and a
  non-zero exit code; non-interactive use is the CLI's job (AC-22).

### Layout

```
┌ Projects ───┐┌ Next ───────────────────┐┌ TRK-147 ────────────────┐
│ All      45 ││ TRK-147 Neovim plugin…  ││ title, status, due, …   │
│ tracker  42 ││ TRK-13  M1-2.4 Dogfood… ││ Why here: …             │
│ Inbox     3 ││ …                       ││ Blocked by / Blocks     │
└─────────────┘│                         ││                         │
┌ Views ──────┐│                         ││ Notes                   │
│  Next       ││                         ││                         │
│  Mine       ││                         ││                         │
│  All        ││                         ││                         │
└─────────────┘└─────────────────────────┘└─────────────────────────┘
 keys for the focused column · messages · errors
```

- **Projects column:** first **All projects** (the owner's decision), the
  equivalent of `--all-projects`: Next there is the PRD's merged ranked list.
  Then open projects with open-task counts (archived ones
  on a toggle). A shared project is marked `[shared]` here, in the move
  picker and on the detail's `Project:` line (see "Sharing").
- **Views pane,** below Projects and focused on its own, as lazygit stacks
  its panes (TRK-191): Next (ranked), Mine (TRK-222) and All (with the
  CLI's filters and sorts). The panes are numbered Projects 1, Views 2,
  list 3, detail 4.
- **List column:** task name and title; under All projects, the project
  too; an assigned task's person, dimmed, after the title (`@me`,
  `@Dana`). Blocked tasks are marked. The title says the view, and in Next
  whose tasks it shows: `Next: mine and unassigned` or `Next: everyone's
  tasks`.
- **Adding under All projects** puts the task where `tracker add` without
  `--project` would: the inbox.
- **Detail column:** every field `tracker view` shows, the ranking
  explanation (`next --explain`) when in Next, blockers and blocked tasks,
  notes. `Assigned to:` names the person as `tracker view` does, and a
  blocker someone has names them, as `tracker next` does.
- **Minimum size 100×24.** Below it the screen shows only "Terminal too
  small: W×H, need 100×24" until resized.
- **Zoom:** `+` makes the focused column fill the screen; again to restore.
- **Status bar:** keys for the focused column, then the result of the last
  action ("done TRK-147") or its error, worded as the CLI words it.

### Keys

Following lazygit's conventions:

| Key | Action |
| --- | --- |
| `h` `l` / `Tab` `Shift-Tab` | previous / next column |
| `1` `2` `3` `4` | jump to a pane |
| `j` `k`, `g` `G` | move in a column; top, bottom |
| `Enter` / `Esc` | drill in / back, close a pop-up |
| `/` | find: search titles and notes in the current project, with `tracker find`'s matching; the list shows the results until `Esc` |
| `J` `K` | move the selected task down / up (explicit ranking only) |
| `f` | filters and sort for the All view (label, status, due; sort, reverse) |
| `?` | keys for the focused column |
| `a` | quick add: one-line title, `Enter` adds to the selected project |
| `A` | full add form: title, due, priority, labels, notes, deps, recurrence |
| `s` `d` `w` `c` `o` | start, done, wait, cancel, reopen |
| `e` | edit form for the selected task |
| `D` | dependencies of the selected task |
| `@` | assign the selected task: a picker of the project's people |
| `E` | Next: everyone's tasks, or again mine and unassigned (`next --everyone`) |
| `m` | move the selected task to another project |
| `x` | menu of every action available here |
| `+` | zoom the focused column |
| `q` | quit |

- *Builder-check call:* `/` is the TUI's way into `tracker find`, not a
  separate narrowing of the rows on screen, so there is no TUI-only
  matching; Find is therefore not a view of its own.
- Cancel, archive project and move ask for `y`/`n` first.
- Notes are edited in `$EDITOR`, as `tracker add -e` does: the TUI suspends,
  restores the terminal, and resumes when the editor exits. No write lock is
  held meanwhile.
- Mouse: click to focus a column or select a row; the wheel scrolls.

### Sharing (TRK-222)

Sharing design §2 and §6.7–6.8: the TUI shows shared projects, people's
names and who has a task, can assign, and has a Mine view. Inviting and
accepting stay in the CLI.

- **Mine** lists every open task (pending, active, waiting) assigned to me,
  in the order of `tracker list --for me`, within the selected project or
  all of them. Like Next, it takes only the label filter. In a store with
  no shared project it is empty until I assign myself something.
- **Next** keeps the CLI's default, mine and unassigned; `E` shows everyone's
  tasks, like `--everyone`, for the rest of the session.
- **People are named** by `tracker-app`'s `person_name` in rows and
  blockers and `person_label` in the detail, so the TUI and CLI agree: `me`
  (or `Ray (me)` in the detail once I have a name), a display name, the
  start of a share code for someone with no name yet, or `unknown person
  (…)` for a stale ID.
- **Assigning:** `@` opens a picker of the project's people, me first, then
  the others by name, then *unassigned*, on the current assignee. The add
  and edit forms end with an *Assigned to* field with the same choices,
  changed with `←`/`→` or `Space`. Both call `assign_tasks` (or
  `NewTask::assignee`) with text that `find_person` resolves to that person
  (`tracker_app::people::assignable`), so the CLI's checks apply. People
  who left are not offered. A current assignee who cannot be named (an
  unknown person) is shown as a choice that keeps them. The edit form
  assigns first, then edits, so a refused person changes nothing.
- **Shared** means, until rosters exist, that the project's ops name a
  person besides me (`View.people`); `app::is_shared` is the one place to
  change.
- **Untrusted text:** names, titles and notes from other people can hold
  escape sequences. ratatui drops control characters when it fills the
  screen buffer, and everything the TUI draws goes through it; a test with
  a hostile name, title and notes pins this.

### Colour

Sparing, on the terminal's own palette so light and dark themes both work:

- focused column border green, others dim; selected row with a background
  highlight;
- active yellow, done green, cancelled dim; a blocked task's name red; an
  overdue due date red;
- everything else in the default colours. `NO_COLOR` turns colour off;
- a task row's state also as a one-cell marker before its name (`●` active,
  `○` waiting, `!` blocked, `✓` done, `×` cancelled, blank for pending), so
  it reads without colour and on the selected row.

### Data flow and refresh

- Each action runs one `tracker-app` call, in one short write transaction,
  then reloads what the screen shows. Forms collect input first; the
  transaction starts only when the user confirms.
- An event loop polls input and, about every 500 ms, `data_version`. When it
  changes, the TUI reloads the view and keeps the selection on the same task
  ID where it still exists.
- Errors from `tracker-app` show in the status bar; the TUI never exits on a
  rejected action. Outcomes the CLI prints as warnings (starting an active
  task, finishing a blocked one, a dropped dependency, skipped import ops)
  come back from `tracker-app` as data, and the TUI shows them in the
  status bar.
- A moved task gets a new ID (ADR 0006); the selection follows it.
- The empty-store check for first-run import happens before anything
  creates the inbox, since reading commands create it and import then
  refuses.

### The keystroke measure

Capture and finish, from the Next view: `a`, the title, `Enter`, then `d` on
the new task, so 3 keystrokes plus the title. The quick add selects the new
task so `d` applies to it. The test runs in a named project, so the task's
destination is fixed. A TUI test drives exactly this sequence against a
temporary store and asserts the task is done; `USER_GUIDE.md` states the
count.

### Testing

- `tracker-app`: unit and integration tests moved with the code; the CLI's
  existing tests prove the CLI did not change.
- `tracker-tui`: the app state machine (keys in, state and store changes out)
  tested without a terminal; rendering tested with ratatui's `TestBackend`
  and `insta` snapshots, which the workspace already uses.
- Refresh: a test changes the store through `tracker-app` from outside the
  TUI state and asserts the next poll shows it.
- Every new task follows `AGENTS.md`: failing test first, `just ci` green.

### Documentation

- `USER_GUIDE.md`: a TUI section with keys and the keystroke count.
- `skills/tracker/SKILL.md`: `tracker tui` (and that agents should use the
  CLI).
- Architecture §4.1 and §12, and the M3 section of the implementation plan,
  updated to match; a new ADR for the crate rule, listed in
  `docs/adr/README.md`.

## Work breakdown

Tracker holds the task list (`tracker list --project tracker --label m3`),
with each task's dependencies and a note pointing to the sections above.
TRK-58 is the parent. At approval the work was split into four phases:

- **A, shared library** (TRK-155 to TRK-158): ADR and crate rules, then move
  the write path, parsing and config, and task-management command logic into
  `tracker-app`.
- **B, TUI shell** (TRK-159 to TRK-162): the crate, both commands, layout,
  views and refresh.
- **C, workflows** (TRK-163 to TRK-170): capture and status, forms, deps and
  move, projects, import/export, mouse, reordering, find and filters.
- **D, documentation and exit check** (TRK-171), then module doc comments
  across the workspace (TRK-175), added by the owner as a v2 release
  criterion.
- Publishing to crates.io (TRK-119) was briefly part of v2, then taken out
  the same day; v2 ships as GitHub release binaries.

## Left to the builder

- The exact `tracker-app` API, module layout and error types.
- ratatui widget choices, the event-loop structure, and the poll interval
  (around 500 ms).
- Form layout and field validation messages (reuse the CLI's wording).
- Exact colours within the scheme above.
