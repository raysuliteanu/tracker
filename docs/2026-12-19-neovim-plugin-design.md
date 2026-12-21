# Neovim plugin for Tracker: design

**Date:** 2026-12-19  
**Status:** Approved by the owner, 2026-12-19.  
**Task:** TRK-144. Moving it to its own repository later is TRK-145.

## Intent

The owner wants to do the most common Tracker tasks without leaving Neovim,
mainly to make dogfooding easier: add, start, finish, list and find, view, and
see the configuration. The first version only runs the installed `tracker`
CLI; nothing in Tracker's Rust code needs to change for it.

## Goals

- `:Tracker` commands and `<leader>T` keymaps for: add, next (the ranked
  list), find, view, start, done and config.
- Lists open in the picker the owner already uses (snacks.nvim, LazyVim's
  default), with a preview of each task and actions to view, start and finish
  it.
- A task name under the cursor (such as `TRK-12` in a commit message or a
  note) is the default task for view, start and done.
- Everything behaves as the CLI does: the default project, the date format,
  `TRACKER_HOME`, and its messages and errors.
- `:checkhealth tracker` says whether the plugin can work: above all, whether
  `tracker` is found.
- Tested in CI with headless Neovim against a freshly built `tracker`.

## Non-goals

- Editing fields, notes, dependencies, recurrence or projects; sync and daemon
  commands. They stay in the terminal for now.
- Speaking to Tracker other than through the CLI: no long-running process, no
  compiled Rust module (ruled out for now; see Approaches).
- Publishing to other users. That comes with TRK-145.

## Anti-goals

- A plugin that blocks the editor while `tracker` runs.
- Its own interpretation of Tracker's rules or formats. The CLI decides; the
  plugin shows what the CLI says.

## Approaches

| Option | What it trades off | Decision |
| --- | --- | --- |
| **A. Lua plugin in this repository, `editors/nvim/`** | Changes to the CLI's JSON and the plugin land together and are tested together in CI; the owner points lazy.nvim at the checkout. Installing from a subfolder is unusual for other people. | **Chosen** for dogfooding. |
| B. Separate `tracker.nvim` repository | The usual layout; installs with any package manager. Two repositories to keep in step: the plugin must check the CLI's `schema_version` and a minimum `tracker` version. | Later (TRK-145), with install examples for vim.pack, lazy.nvim, mini.deps, rocks.nvim and others. |
| Long-running `tracker` process over stdio (like a language server), or Rust compiled into a Neovim module | Faster, and could push changes to the editor; much more to build and maintain. | Ruled out for now. Worth revisiting if a task panel needs to update itself. |

## Decided

### Commands

| Command | Does |
| --- | --- |
| `:Tracker` or `:Tracker next` | Picker over `tracker --json next` |
| `:Tracker add [title]` | `tracker add <title>`; without a title, asks for one with `vim.ui.input` |
| `:Tracker find {text}` | Picker over `tracker --json find <text>` |
| `:Tracker view [task]` | `tracker view <task>` in a floating window |
| `:Tracker start [task]`, `:Tracker done [task]` | `tracker start` / `tracker done` |
| `:Tracker config` | `tracker config show` and `tracker config path`, together in a floating window |

`[task]` defaults to the task name under the cursor; with none there, the
command opens the next picker, and choosing a task there runs the command on
it (added after the final review: choosing only viewed it). Subcommands complete on the
command line.

### Health check

`:checkhealth tracker` (`lua/tracker/health.lua`, using `vim.health`) reports:

| Check | Result |
| --- | --- |
| Neovim 0.10 or later | error if older, since the plugin needs `vim.system` |
| `tracker` found, as `cmd` on `PATH` (`vim.fn.exepath`) | error if not, with how to install it or set `cmd`; ok with its full path |
| `tracker version` runs | ok with the version, such as `tracker 0.1.0 (518362f)`; error with its output if it fails |
| `tracker --json config path` returns `schema_version` 1 | ok with the config and database paths; error if the JSON is another version, naming the version found |
| snacks.nvim installed | ok; otherwise a warning that lists use `vim.ui.select`, without previews |

Health checks may wait for `tracker` (`vim.system(...):wait()`), unlike commands.

### Keymaps

Prefix `<leader>T`, because the owner's LazyVim test extra (neotest) uses
`<leader>t`: `<leader>Tn` next, `<leader>Ta` add, `<leader>Tf` find,
`<leader>Tv` view, `<leader>Ts` start, `<leader>Td` done, `<leader>Tc`
config, with a which-key group named "tracker" when which-key is present. The
prefix is configurable, and keymaps can be turned off.

### Picker

- snacks.nvim's picker when it is installed: each item shows the task's name
  and title (and `[blocked by ...]` as `next` does), and the preview shows
  `tracker view <task>`.
- Actions: `<CR>` view; start and done on `s` and `d` in the list's normal
  mode (after one `<Esc>`), and on `<A-s>` and `<A-x>` while typing in the
  search box (snacks uses `<C-s>`, `<C-d>` and `<A-d>`); configurable, and
  shown in the picker's title. On macOS the `<A-…>` keys need the terminal to
  send Option as Alt. After start or done, the list refreshes (owner's choice,
  2026-12-19).
- Without snacks, `vim.ui.select` lists the same items; choosing one views it.
  Start and done are then commands only.

### Output

- **Lists come from JSON:** `tracker --json next|find`, `result.kind` is
  `tasks`, and each item has `name`, `title`, `status`, `id` and `blocked_by`.
  The plugin checks `schema_version` is 1 and says so if not.
- **Views come from text:** `tracker view` and `tracker config show|path` print
  what the user would see in a terminal, in their date format, so the plugin
  shows that text as it is.
- **Results and errors are notifications:** the CLI's own line (`added
  INBOX-7`, `done INBOX-3`), and on failure its `error: ...` line, at error
  level. Warnings on stderr after success (such as "already active ...;
  someone else may be working on it") are notified at warning level.

### Running the CLI

- `vim.system` with a callback, so Neovim never waits; results reach the UI
  through `vim.schedule`.
- The command is `tracker` on `PATH`, configurable (`cmd`), with extra
  environment if wanted (such as `TRACKER_HOME` for a test store).
- If `tracker` is not found, one clear error says to install it or set `cmd`.

### Layout

```text
editors/nvim/
  plugin/tracker.lua       registers :Tracker, so it works before setup()
  lua/tracker/init.lua     setup(opts), commands, keymaps
  lua/tracker/cli.lua      runs tracker, decodes JSON, reports errors
  lua/tracker/picker.lua   snacks picker, or vim.ui.select
  lua/tracker/float.lua    the floating window for view and config
  lua/tracker/health.lua   :checkhealth tracker
  tests/                   headless tests
  README.md                install with lazy.nvim from the checkout, commands, options
```

Requires Neovim 0.10 or later (`vim.system`).

### Installing for the owner

```lua
{ dir = "~/src/tracker/editors/nvim", name = "tracker.nvim", opts = {} }
```

### Tests

- `nvim --headless -l editors/nvim/tests/run.lua` with plain assertions, run by
  `just nvim-test`, against `target/debug/tracker` and a temporary
  `TRACKER_HOME`.
- Covered: each command's CLI call and its notification; the task name under
  the cursor; JSON decoding and the `schema_version` check; errors (unknown
  task, `tracker` missing); the `vim.ui.select` fallback with a stubbed
  `vim.ui.select`; the health check with `tracker` present and with `cmd`
  pointing at a missing program. The snacks picker itself is not tested headless.
- CI installs a pinned Neovim and runs `just nvim-test` after the Rust build.

### Docs

`:help tracker` (`editors/nvim/doc/tracker.txt`, added at the owner's request);
`editors/nvim/README.md`; a short "Neovim" section in `USER_GUIDE.md` pointing
to it; the README's "Learn more".

## Left to the builder

- How CI installs Neovim (a release archive or an action), pinned to a version.
- Floating window size and borders; following LazyVim's look where it is free.
- Whether `:Tracker add` also accepts `--project` (useful, small; leave out if
  it complicates the first version).

## Builder check (self-review)

Questions a builder would ask, and their answers:

- *Which `tracker` does the plugin run in CI?* `target/debug/tracker`, set with
  `cmd`, never the user's installed one or real store (the tests set
  `TRACKER_HOME`).
- *What if a task name under the cursor is ambiguous or unknown?* The CLI's
  error is shown, as for any other error.
- *Does the plugin need the daemon or sync?* No. Writes start the daemon as
  they do from a terminal, when sync is on.
- *What about `141` and the pager?* The plugin always captures output, so the
  pager never runs and no command sees a closed pipe.
