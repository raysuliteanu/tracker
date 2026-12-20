# Tracker

Tracker is an offline-first task manager for the terminal. It keeps your tasks
on your own machine, tells you what to do next, and can sync between your own
devices with end-to-end encryption.

I built it to fix my own frustrations with task tools, and I hope it is useful
to others too:

- **Easier than Taskwarrior.** Useful defaults you can discover, without a dense
  command grammar to master first.
- **More capable than Taskline or todo.txt.** Projects, priorities, due dates,
  labels, dependencies, recurring tasks, ranking that explains itself, and
  JSON output for scripts and AI agents.
- **More focused than Linear.** Personal work first, without the process and
  configuration of a team project-management platform.
- **Open source**, under MIT or Apache-2.0, with your data local and encrypted
  before it leaves your devices.

## Project status

Tracker is a work in progress and not yet released; interfaces and stored
formats may still change.

| Version | Milestone | Status | Notes |
| --- | --- | --- | --- |
| v1 | M0: dogfood CLI | Complete | Local projects and tasks, ranking, search, configuration, JSON output, completions, export and import, the agent skill |
| | M1: dependencies and recurrence | Complete | Blockers, cycle handling, recurring tasks, moving tasks between projects |
| | M2: personal sync | Complete | End-to-end encrypted sync between your devices through a self-hostable relay, a background daemon, recovery and repair |
| | M2: release checks | Pending | The independent security review, required before release to others; a second person following the self-hosting guide |
| v2 | M3: terminal UI | In progress | `tracker tui` and `tracker-tui`: every task-management workflow in a three-column terminal UI; release with cargo-release and crates.io still to come |
| v3 | M4: web UI | Pending | Not started |
| v4 | M5: sharing | Pending | Not started; designed for from v1 |

Dogfooding continues alongside every milestone. The
[implementation plan](docs/implementation-plan.md) has the task-level detail.

## Install

Download the `tracker-cli` archive for your machine from the
[releases page](https://github.com/raysuliteanu/tracker/releases), or install it
with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall):

```sh
cargo binstall --git https://github.com/raysuliteanu/tracker tracker-cli
```

To build from source, run `cargo install --path crates/tracker-cli` in a
checkout. The [user guide](USER_GUIDE.md#2-installing) covers checksums,
shell completions and upgrading.

## Quick start

```sh
tracker add "Write the report" --due 2026-12-31 --priority high
tracker add "Book flights"
tracker next                # most pressing first
tracker start INBOX-1
tracker done INBOX-1
tracker list                # every task, with its status
tracker tui                 # or browse and change them in the terminal UI
```

The first command creates the Inbox project; tasks are named by project key and
number, such as `INBOX-1`.

## Learn more

- [User guide](USER_GUIDE.md): tasks, projects, dependencies, recurring
  tasks, configuration, syncing your devices, scripting, and the terminal UI.
- [Architecture](ARCHITECTURE.md): how Tracker is built, with diagrams.
- [Self-hosting a sync relay](docs/self-hosting.md).
- [JSON schemas](docs/json-schema.md) for scripts.
- [Neovim plugin](editors/nvim/README.md): Tracker from your editor.
- [Contributing](CONTRIBUTING.md): building, testing and releasing Tracker.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Tracker by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
