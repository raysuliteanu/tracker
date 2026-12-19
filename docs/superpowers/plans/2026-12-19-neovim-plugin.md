# Neovim plugin Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Lua plugin in `editors/nvim/` that runs the `tracker` CLI to add, list, find, view, start and finish tasks, show the configuration, and report its health.

**Architecture:** `cli.lua` runs `tracker` with `vim.system` (asynchronously for commands, waiting only in the health check and tests) and decodes `--json`. `init.lua` holds `setup()`, the `:Tracker` subcommands and keymaps; `picker.lua` shows task lists in snacks.nvim or `vim.ui.select`; `float.lua` shows text; `health.lua` serves `:checkhealth tracker`. Tests run headless Neovim against `target/debug/tracker` and a temporary `TRACKER_HOME`.

**Tech Stack:** Lua for Neovim 0.10+ (`vim.system`, `vim.json`, `vim.health`, `vim.ui`), snacks.nvim (optional), `just`, GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-12-19-neovim-plugin-design.md`

## Global Constraints

- Neovim 0.10 or later; never block the editor in commands (only `health.lua` and tests may call `:wait()`).
- The plugin runs the CLI only; no Rust changes. Lists use `tracker --json`; views use the CLI's text (`tracker view`, `tracker config show`, `tracker config path`).
- JSON results must have `schema_version` 1; otherwise report `tracker JSON schema_version <n> is not supported; this plugin expects 1`.
- Notifications show the CLI's own first stdout line on success, and its `error: ...` line (without the `error: ` prefix) at `vim.log.levels.ERROR` on failure.
- Keymap prefix `<leader>T` (configurable; `keymaps = false` turns them off); which-key group "tracker" when which-key is loaded.
- Picker keys (configurable): `<CR>` view; in the list's normal mode (after one `<Esc>`) `s` start and `d` done; while typing in the search box `<A-s>` start and `<A-x>` done (Alt; snacks already uses `<C-s>`, `<C-d>` and `<A-d>`). The picker's title shows the keys. The README notes that on macOS the terminal must send Option as Alt/Meta for the `<A-…>` keys.
- `:help tracker` documents the plugin (`editors/nvim/doc/tracker.txt`); the generated `doc/tags` is not committed.
- Tests never touch the user's store or installed `tracker`: `cmd` = `TRACKER_BIN`, `env` = `{ TRACKER_HOME = <temp>, TRACKER_DAEMON = "off" }`.
- Commit with jj (`jj commit -m ... <paths>`), conventional commits mentioning TRK-144; run `just ci` and `just nvim-test` before each commit.

## Review Focus

1. **`tracker` not installed or `cmd` wrong:** every command notifies one clear error naming `cmd`, instead of a Lua stack trace (test in Task 1).
2. **No task name under the cursor:** `view`, `start` and `done` open the next picker instead of failing (test in Task 2).
3. **A task name next to punctuation** (`(TRK-12)`, `TRK-12:`, `trk-12.5c`): the name under the cursor is found without the punctuation (test in Task 2).
4. **An empty list** (no open tasks, nothing found): notify `no tasks` rather than open an empty picker (test in Task 3).
5. **A title with quotes, spaces or a leading hyphen** in `:Tracker add`: passed as one argument, never through a shell (test in Task 2).

---

### Task 1: Running the CLI, and the test harness

**Files:**
- Create: `editors/nvim/lua/tracker/cli.lua`
- Create: `editors/nvim/tests/run.lua`, `editors/nvim/tests/cli_test.lua`
- Modify: `justfile` (add `nvim-test`), `.github/workflows/ci.yml` (install Neovim, run `just nvim-test`), `mise.toml` (pin `neovim`)

**Interfaces:**
- Produces: `cli.config` table `{ cmd = "tracker", env = nil }`; `cli.run(args: string[], opts: { json?: boolean }, callback: fun(result: Result))`; `cli.run_sync(args, opts) -> Result`. `Result = { ok: boolean, code: integer, stdout: string, stderr: string, data: table|nil, message: string|nil, error: string|nil }`, where `message` is the first stdout line and `error` the CLI's error line without `error: `, or a plugin error (missing `cmd`, bad JSON, wrong `schema_version`).
- Produces (tests): `tests/run.lua` loads every `tests/*_test.lua`; each returns `{ [name] = function(h) end }`, where `h` offers `h.eq(a, b, msg)`, `h.ok(v, msg)`, `h.home()` (a fresh temporary `TRACKER_HOME`, also set in `cli.config.env`), `h.wait(predicate)` (wraps `vim.wait(5000, ...)`), and `h.notifications` (captured `vim.notify` calls as `{ msg, level }`). It exits non-zero if any test fails.

- [ ] **Step 1: Write the failing tests** in `cli_test.lua`:

```lua
return {
  run_sync_decodes_json = function(h)
    h.home()
    h.ok(require("tracker.cli").run_sync({ "add", "first" }, {}).ok)
    local r = require("tracker.cli").run_sync({ "next" }, { json = true })
    h.ok(r.ok); h.eq(r.data.result.kind, "tasks"); h.eq(r.data.result.data[1].name, "INBOX-1")
  end,
  errors_lose_their_prefix = function(h)
    h.home()
    local r = require("tracker.cli").run_sync({ "view", "NOPE-1" }, {})
    h.eq(r.ok, false); h.eq(r.code, 3); h.eq(r.error, "task NOPE-1 was not found")
  end,
  a_missing_command_is_one_clear_error = function(h)
    local cli = require("tracker.cli"); local saved = cli.config.cmd
    cli.config.cmd = "/nonexistent/tracker"
    local r = cli.run_sync({ "next" }, { json = true }); cli.config.cmd = saved
    h.eq(r.ok, false); h.ok(r.error:find("/nonexistent/tracker", 1, true))
  end,
  run_is_asynchronous = function(h)
    h.home(); local got
    require("tracker.cli").run({ "add", "async" }, {}, function(r) got = r end)
    h.wait(function() return got ~= nil end); h.eq(got.message, "added INBOX-1")
  end,
}
```

- [ ] **Step 2: Run `just nvim-test` to verify they fail** (Expected: `module 'tracker.cli' not found`).

`just nvim-test` = `cargo build -p tracker-cli` then `TRACKER_BIN=$PWD/target/debug/tracker nvim --headless -u NONE -l editors/nvim/tests/run.lua`.

- [ ] **Step 3: Implement `cli.lua`.** `vim.system({ cmd, "--json"?, ...args }, { text = true, env = config.env }, on_exit)`; a missing program raises from `vim.system`, so catch it with `pcall` and return `error = "tracker command not found: <cmd>; install tracker or set cmd in setup()"`. Callbacks reach the caller through `vim.schedule`. Check `schema_version` per the Global Constraints.

- [ ] **Step 4: Add the CI step**: install a pinned Neovim (0.13.0, for example with `rhysd/action-setup-vim@v1`) and run `just nvim-test` after `just ci`. Pin `neovim` in `mise.toml` for local use.

- [ ] **Step 5: Run `just nvim-test`** (Expected: 4 passed) **and `just ci`.**

- [ ] **Step 6: Commit** `feat: run the tracker CLI from Neovim (TRK-144)`.

### Task 2: Commands, keymaps, task under the cursor, floating window

**Files:**
- Create: `editors/nvim/lua/tracker/init.lua`, `editors/nvim/lua/tracker/float.lua`, `editors/nvim/plugin/tracker.lua`
- Test: `editors/nvim/tests/commands_test.lua`

**Interfaces:**
- Consumes: `cli.run`, `cli.config` (Task 1).
- Produces: `require("tracker").setup(opts)` with `opts = { cmd?, env?, keymaps? = true, prefix? = "<leader>T", picker_keys? = { start = { "s", "<A-s>" }, done = { "d", "<A-x>" } } }`; functions `add(title?)`, `view(task?)`, `start(task?)`, `done(task?)`, `config()`, `next()`, `find(text)` (the last two call `picker`, Task 3; until then they may be stubs); `task_under_cursor() -> string|nil`; `float.show(title: string, lines: string[])`. `:Tracker {subcommand} [args]` with completion of the subcommand names `next add find view start done config`; no subcommand means `next`.

- [ ] **Step 1: Write the failing tests:**
  - `add_notifies_the_cli_line`: `add("Write the report")` → notification `added INBOX-1`.
  - `add_passes_odd_titles_as_one_argument`: `add([[it's "quoted" -and spaced]])`, then `tracker --json view INBOX-1` (via `cli.run_sync`) has that exact title.
  - `start_and_done_use_the_name_under_the_cursor`: a buffer line `see (inbox-1): soon`, cursor on `1`; `start()` → `active INBOX-1`; `done()` → notification starting `done INBOX-1`.
  - `name_under_cursor_ignores_punctuation`: for `(TRK-12)`, `TRK-12:` and `trk-12.5c`, `task_under_cursor()` returns `TRK-12`, `TRK-12`, `trk-12.5c`; on a line without a name, `nil`.
  - `without_a_name_view_opens_the_picker`: stub `require("tracker.picker").pick` and assert it was called.
  - `view_and_config_show_cli_text`: stub `float.show`; `view("INBOX-1")` shows lines including `Name: INBOX-1`; `config()` shows lines including `config:` and `database:` and `date_format`.
  - `setup_maps_the_prefix`: after `setup({ prefix = "<leader>T" })`, `vim.fn.maparg("<leader>Ta", "n")` is not empty; after `setup({ keymaps = false })` in a fresh run it is.
  - `errors_notify_at_error_level`: `view("NOPE-1")` → notification `task NOPE-1 was not found` at `vim.log.levels.ERROR`.

- [ ] **Step 2: Run `just nvim-test`** (Expected: the new tests fail, `module 'tracker' not found`).

- [ ] **Step 3: Implement.** The name under the cursor: scan the line for `[A-Za-z][A-Za-z0-9]*%-%d+` optionally followed by `%.%x+`, returning the match that covers the cursor column. `plugin/tracker.lua` only creates the `:Tracker` command (calling into `init.lua` lazily) and does not call `setup`. `add` without a title uses `vim.ui.input({ prompt = "Task: " })`. `config()` runs `config show` and `config path` and shows both outputs, separated by a blank line. Keymaps: `n` next, `a` add, `f` find (asks with `vim.ui.input`), `v` view, `s` start, `d` done, `c` config; register the which-key group with `require("which-key").add` when it loads.

- [ ] **Step 4: Run `just nvim-test`** (Expected: all pass) **and `just ci`.**

- [ ] **Step 5: Commit** `feat: Neovim commands to add, view, start and finish tasks (TRK-144)`.

### Task 3: Picker for next and find

**Files:**
- Create: `editors/nvim/lua/tracker/picker.lua`
- Modify: `editors/nvim/lua/tracker/init.lua` (`next`, `find`)
- Test: `editors/nvim/tests/picker_test.lua`

**Interfaces:**
- Consumes: `cli.run`, `float.show`, and `view/start/done` (Tasks 1–2).
- Produces: `picker.pick(title: string, items: Task[], actions: { view: fun(item), start: fun(item), done: fun(item) }, refresh: fun(done: fun(items: Task[])))`, where `Task` is an item of `result.data` from `tracker --json next|find` (`name`, `title`, `status`, `blocked_by`).

- [ ] **Step 1: Write the failing tests** (snacks absent in `-u NONE`, so the fallback runs):
  - `next_lists_tasks_in_rank_order`: add two tasks, one with `--priority high`; stub `vim.ui.select` to record its items; `next()` → the first item's text starts with the high-priority task's name.
  - `blocked_tasks_show_their_blockers`: a task added with `--deps INBOX-1` → its item text ends with `[blocked by: <title of INBOX-1>]`.
  - `choosing_an_item_views_it`: the stub picks the first item → `float.show` is called with that task's `tracker view` text.
  - `find_lists_matches`: `find("report")` lists only tasks whose title or notes contain `report`.
  - `an_empty_list_says_so`: `next()` on an empty store → notification `no tasks`, and `vim.ui.select` is not called.

- [ ] **Step 2: Run `just nvim-test`** (Expected: the new tests fail).

- [ ] **Step 3: Implement `picker.pick`.** With snacks (`pcall(require, "snacks")` and `Snacks.picker`): `Snacks.picker.pick` with items `{ text = "<name> <title>[ blocked by: ...]", task = item }` and a title such as `Tracker: next   s/<A-s> start  d/<A-x> done`; `confirm` views; actions `start` and `done` bound from `picker_keys`: the plain letters in the list window's normal mode (`win.list.keys`) and the `<A-…>` keys in the input window in `i` and `n` mode (`win.input.keys`), each followed by `refresh` and `picker:find()` with the new items; the preview runs `tracker view <name>` asynchronously and sets the preview's lines when it returns, caching the text per name. Without snacks: `vim.ui.select(items, { prompt = title, format_item = ... }, function(item) actions.view(item) end)`.

- [ ] **Step 4: Run `just nvim-test`** (Expected: all pass) **and `just ci`. Then try it by hand in your own Neovim with snacks**: `:Tracker`, preview, `<A-s>`, `<A-x>`.

- [ ] **Step 5: Commit** `feat: Neovim picker for next and find (TRK-144)`.

### Task 4: Health check

**Files:**
- Create: `editors/nvim/lua/tracker/health.lua`
- Test: `editors/nvim/tests/health_test.lua`

**Interfaces:**
- Consumes: `cli.run_sync`, `cli.config` (Task 1).
- Produces: `require("tracker.health").check()`, run by `:checkhealth tracker`.

- [ ] **Step 1: Write the failing tests**, stubbing `vim.health.ok/warn/error/start` to record `{ level, msg }`:
  - `a_working_tracker_is_healthy`: ok messages include the full path of `cmd`, a message starting `tracker `, and the config and database paths; no errors.
  - `a_missing_tracker_is_an_error`: `cmd = "/nonexistent/tracker"` → one error naming it, with advice to install tracker or set `cmd`; the later checks are skipped.
  - `snacks_missing_is_a_warning`: under `-u NONE` → a warning mentioning `vim.ui.select`.

- [ ] **Step 2: Run `just nvim-test`** (Expected: the new tests fail).

- [ ] **Step 3: Implement `check()`** with the five checks of the spec's Health check table, in that order, using `vim.fn.exepath(cmd)` for the path, `tracker version` for the version, and `tracker --json config path` for the `schema_version` and paths.

- [ ] **Step 4: Run `just nvim-test`** (Expected: all pass) **and `just ci`.**

- [ ] **Step 5: Commit** `feat: :checkhealth tracker (TRK-144)`.

### Task 5: Documentation, `:help tracker`, and dogfooding setup

**Files:**
- Create: `editors/nvim/README.md`, `editors/nvim/doc/tracker.txt`
- Modify: `USER_GUIDE.md` (a "Neovim" subsection in §11, Scripting and AI agents), `README.md` ("Learn more"), `.gitignore` (`editors/nvim/doc/tags`)
- Test: `editors/nvim/tests/help_test.lua`

- [ ] **Step 0: Write the failing test `help_tracker_opens`**: run `:helptags editors/nvim/doc` (path from `run.lua`), then `:help tracker`; the current buffer's name ends with `doc/tracker.txt`, and `:help :Tracker`, `:help tracker-keymaps` and `:help tracker-setup` also open it. Run `just nvim-test` (Expected: fail, no help file).

- [ ] **Step 0b: Write `doc/tracker.txt`** in Vim help format (`*tracker.txt*` header, a table of contents, and tags `*tracker*`, `*:Tracker*`, `*tracker-commands*`, `*tracker-keymaps*`, `*tracker-picker*`, `*tracker-setup*`, `*tracker-health*`), covering requirements, commands, keymaps, picker keys (including the macOS Option note), options and `:checkhealth tracker`, with a `vim:tw=78:ts=8:ft=help:norl:` modeline. Run `just nvim-test` (Expected: pass).

- [ ] **Step 1: Write `editors/nvim/README.md`** (pointing to `:help tracker` for details): requirements (Neovim 0.10+, `tracker` on `PATH`, snacks.nvim optional); installing with lazy.nvim from a checkout, exactly `{ dir = "~/src/tracker/editors/nvim", name = "tracker.nvim", opts = {} }`; the commands and keymaps tables from the spec; options (`cmd`, `env`, `keymaps`, `prefix`); `:checkhealth tracker`; a note that it moves to its own repository later (TRK-145).

- [ ] **Step 2: Add the guide and README links**, then run the repository's Markdown link check (as used for TRK-127) and `just ci`.

- [ ] **Step 3: Commit** `docs: document the Neovim plugin (TRK-144)`, then `tracker done TRK-144`.
