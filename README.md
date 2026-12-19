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

Tracker is a work in progress and is not yet a stable release. The current builds are intended for the owner's testing and dogfooding; interfaces and stored formats may change.

- **M0 — Dogfood CLI:** implemented, including local projects and tasks, ranking, search, configuration, JSON output, completions, export/import, and the agent skill. Dogfooding continues in parallel and is not a fixed-duration milestone gate.
- **M1 — Dependencies and recurrence:** implemented, including task blockers, cycle handling, and recurring tasks. Real-world validation continues in parallel.
- **M2 — Personal sync:** planned encrypted multi-device sync and background synchronization.
- **M3 — TUI:** planned terminal interface over the same core and store.
- **M4 — Web UI:** planned browser peer, building on the core's WebAssembly compatibility.

M0, M1, and M2 make up the planned v1. See `docs/implementation-plan.md` for task-level details and `docs/dogfood.md` for the current dogfood checklist.

## Install

Download the `tracker-cli` archive for your machine from the
[releases page](https://github.com/raysuliteanu/tracker/releases), or install it
with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall):

```sh
cargo binstall --git https://github.com/raysuliteanu/tracker tracker-cli
```

To build from source, run `cargo install --path crates/tracker-cli` in a
checkout. The [user guide](docs/user-guide.md#2-installing) covers checksums,
shell completions and upgrading.

## Quick start

```sh
tracker add "Write the report" --due 2026-12-31 --priority high
tracker add "Book flights"
tracker next                # most pressing first
tracker start INBOX-1
tracker done INBOX-1
tracker list                # every task, with its status
```

The first command creates the Inbox project; tasks are named by project key and
number, such as `INBOX-1`.

## Learn more

- [User guide](docs/user-guide.md): tasks, projects, dependencies, recurring
  tasks, configuration, syncing your devices, and scripting.
- [Self-hosting a sync relay](docs/self-hosting.md).
- [JSON schemas](docs/json-schema.md) for scripts.
- [Contributing](CONTRIBUTING.md): building, testing and releasing Tracker.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Tracker by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
