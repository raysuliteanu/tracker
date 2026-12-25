# tracker.nvim

Add, list, find, view, start, finish and assign [Tracker](../../README.md)
tasks without leaving Neovim. The plugin runs the installed `tracker` program, so it
uses the same store, default project, date format, messages and errors as the
command line, and it never blocks the editor.

The full documentation is `:help tracker`. The plugin lives in the Tracker
repository while it is new; it will move to its own repository.

## Requirements

- Neovim 0.10 or later.
- `tracker` on your `PATH`, or named with the `cmd` option. Assignment needs
  tracker 0.3.0 or later; `:checkhealth tracker` says when it is older.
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
| `:Tracker` or `:Tracker next` | Open tasks in rank order, in a picker: yours and unassigned ones |
| `:Tracker next --everyone` | Every open task, whoever it is assigned to |
| `:Tracker next --for {person}` | The tasks assigned to that person |
| `:Tracker add [title]` | Add a task; without a title, asks for one |
| `:Tracker find {text}` | Tasks whose title or notes contain the text, in a picker |
| `:Tracker view [task]` | Show the task in a floating window |
| `:Tracker start [task]` | Mark the task active |
| `:Tracker done [task]` | Mark the task done |
| `:Tracker assign [task] [person]` | Assign the task; without a person, pick from the project's people |
| `:Tracker unassign [task]` | Assign the task to no one |
| `:Tracker project [name]` | Set the project for this Neovim session; without a name, pick one |
| `:Tracker config` | Show `tracker config show` and `tracker config path` |

`[task]` defaults to the task name under the cursor, such as `TRK-12` in a
commit message, or `YC-3` for a shared project with a local alias; with none
there, the next picker opens, and choosing a task there acts on it. Each of
the CLI's warning lines shows as a warning, also when a command fails or
lists tasks: a task already being active, or sync or sharing needing
attention, such as an invitation that waits for an answer.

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

Picker lines show who a task is assigned to. In the snacks picker, `<CR>`
views a task; `s`, `d`, `a` and `u` start, finish, assign and unassign it in
the list's Normal mode (press `<Esc>` once in the search box), and `<A-s>`,
`<A-x>`, `<A-a>` and `<A-u>` do the same while typing. On macOS, the `<A-…>` keys need the terminal
to send Option as Alt (or Meta).

## Adding from a selection

Select code in Visual mode and press `<leader>Ta`. A float opens with the
selection as notes: its path from the git root, its lines, the commit, a
GitHub permalink when `origin` is on GitHub and the file is committed, and the
text in a fenced code block. Write the title on the first line, edit the
notes if you like, then `:w` or `<C-s>` adds the task; `q` cancels. The file's
`.tracker.toml` chooses the project. See `:help tracker-selection`.

Everyone a project is shared with reads those notes. Before adding the task
to a shared project, `:w` asks, naming the project and how many other people
it is shared with; `confirm_shared_capture = false` turns the question off.

## Projects

Commands use the project `tracker` chooses for Neovim's current directory: the
nearest `.tracker.toml` (`project = "tracker"`), else `default_project` in
Tracker's config. `:Tracker project` sets a project for this Neovim session
only, without changing either; see `:help tracker-project`.

## People and assignment

A person is `me`, a display name or a share code prefix, as for `tracker
assign`. In a project you have not shared, the only person is you. In a
shared project, lists name who each task is assigned to, `:Tracker assign`
offers the project's people, and the task view, as `tracker view` shows it,
says who created the task and who has it while the project has other people. Lists
name people as `tracker` does, and whether a project is shared comes from
`tracker --json project`; `:Tracker assign` asks `tracker share members`.
All of them read what your store has, as of its last sync. With an older
`tracker`, the plugin asks `share members`, which synced first there, once
per project in a Neovim session. Sharing itself (share codes,
invitations, leaving) stays in `tracker share`. See
`:help tracker-people`.

In a shared project, other people write titles, notes, labels, display names
and the project's name. The plugin shows control characters, line breaks and
text-direction characters in them as escapes such as `\u{1b}`, as `tracker`
does, never runs them as commands, and ignores modelines in the windows it
opens.

## Options

```lua
require("tracker").setup({
  cmd = "tracker",          -- the tracker program
  env = nil,                -- extra environment, such as { TRACKER_HOME = "..." }
  keymaps = true,           -- false: no keymaps
  prefix = "<leader>T",
  picker_keys = {
    start = { "s", "<A-s>" },
    done = { "d", "<A-x>" },
    assign = { "a", "<A-a>" },
    unassign = { "u", "<A-u>" },
  },
  confirm_shared_capture = true, -- ask before capturing into a shared project
})
```

## Development

`just nvim-test` runs the tests in headless Neovim against a fresh debug build
of `tracker` and a temporary store.
