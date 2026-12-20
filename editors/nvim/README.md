# tracker.nvim

Add, list, find, view, start and finish [Tracker](../../README.md) tasks
without leaving Neovim. The plugin runs the installed `tracker` program, so it
uses the same store, default project, date format, messages and errors as the
command line, and it never blocks the editor.

The full documentation is `:help tracker`. The plugin lives in the Tracker
repository while it is new; it will move to its own repository (TRK-145).

## Requirements

- Neovim 0.10 or later.
- `tracker` on your `PATH`, or named with the `cmd` option.
- Optional: [snacks.nvim](https://github.com/folke/snacks.nvim), for a picker
  with previews and keys to start and finish tasks. Without it, lists use
  `vim.ui.select`.

## Install

With [lazy.nvim](https://github.com/folke/lazy.nvim), from a checkout of the
Tracker repository:

```lua
{ dir = "~/src/tracker/editors/nvim", name = "tracker.nvim", opts = {} }
```

Then run `:Lazy update tracker.nvim` once, so `:help tracker` works: lazy.nvim
builds a plugin's help index only when it installs or updates it, and it never
installs a plugin from a local folder. Run it again after pulling changes to
the help. Finally, `:checkhealth tracker`.

## Commands

| Command | Does |
| --- | --- |
| `:Tracker` or `:Tracker next` | Open tasks in rank order, in a picker |
| `:Tracker add [title]` | Add a task; without a title, asks for one |
| `:Tracker find {text}` | Tasks whose title or notes contain the text, in a picker |
| `:Tracker view [task]` | Show the task in a floating window |
| `:Tracker start [task]` | Mark the task active |
| `:Tracker done [task]` | Mark the task done |
| `:Tracker project [name]` | Set the project for this Neovim session; without a name, pick one |
| `:Tracker config` | Show `tracker config show` and `tracker config path` |

`[task]` defaults to the task name under the cursor, such as `TRK-12` in a
commit message; with none there, the next picker opens, and choosing a task
there views, starts or finishes it. The CLI's warnings, such as a task
already being active, show as warnings.

## Keymaps

`setup()` maps these in Normal mode, under `<leader>T`:

| Keys | Does |
| --- | --- |
| `<leader>Tn` | next |
| `<leader>Ta` | add a task |
| `<leader>Tf` | find tasks |
| `<leader>Tv` | view task |
| `<leader>Ts` | start task |
| `<leader>Td` | finish task |
| `<leader>Tc` | configuration |
| `<leader>Tp` | project for this session |

In Visual mode, `<leader>Ta` adds a task from the selection (see below).

In the snacks picker, `<CR>` views a task; `s` and `d` start and finish it in
the list's Normal mode (press `<Esc>` once in the search box), and `<A-s>` and
`<A-x>` do the same while typing. On macOS, the `<A-…>` keys need the terminal
to send Option as Alt (or Meta).

## Adding from a selection

Select code in Visual mode and press `<leader>Ta`. A float opens with the
selection as notes: its path from the git root, its lines, the commit, a
GitHub permalink when `origin` is on GitHub and the file is committed, and the
text in a fenced code block. Write the title on the first line, edit the
notes if you like, then `:w` or `<C-s>` adds the task; `q` cancels. The file's
`.tracker.toml` chooses the project. See `:help tracker-selection`.

## Projects

Commands use the project `tracker` chooses for Neovim's current directory: the
nearest `.tracker.toml` (`project = "tracker"`), else `default_project` in
Tracker's config. `:Tracker project` sets a project for this Neovim session
only, without changing either; see `:help tracker-project`.

## Options

```lua
require("tracker").setup({
  cmd = "tracker",          -- the tracker program
  env = nil,                -- extra environment, such as { TRACKER_HOME = "..." }
  keymaps = true,           -- false: no keymaps
  prefix = "<leader>T",
  picker_keys = { start = { "s", "<A-s>" }, done = { "d", "<A-x>" } },
})
```

## Development

`just nvim-test` runs the tests in headless Neovim against a fresh debug build
of `tracker` and a temporary store.
