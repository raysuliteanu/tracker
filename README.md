# Tracker

Tracker is an offline-first task manager for the terminal. It keeps your tasks
on your own machine, tells you what to do next, and can sync between your own
devices with end-to-end encryption. You can also share a project with another
person; your other projects stay yours alone.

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

**Tracker is in limited alpha.** Its releases are for early testers, who help
validate it, sync above all. This is not a general release: anyone else who uses
it does so at their own risk, and nobody gets any guarantees. In particular:

- Sync, sharing and their encryption have **not had an independent security
  review**. One is planned before general availability, possibly before a beta.
- Interfaces and stored formats may still change. Keep
  [backups](USER_GUIDE.md#backups) of anything you care about.

If you are testing, please report what you find in the
[issues](https://github.com/raysuliteanu/tracker/issues).

| Version | Milestone | Status | Notes |
| --- | --- | --- | --- |
| v1 | M0: dogfood CLI | Complete | Local projects and tasks, ranking, search, configuration, JSON output, completions, export and import, the agent skill |
| | M1: dependencies and recurrence | Complete | Blockers, cycle handling, recurring tasks, moving tasks between projects |
| | M2: personal sync | Complete | End-to-end encrypted sync between your devices through a self-hostable relay, a background daemon, recovery and repair |
| | M2: release checks | Pending | The independent security review, required before general availability and possibly before a beta, but not for the alpha; a second person following the self-hosting guide |
| v2 | M3: terminal UI | Complete | `tracker tui` and `tracker-tui`: every task-management workflow in a three-column terminal UI |
| v3 | M4: sharing | In progress | Built and not yet released: invite a person to a project by their share code, edit it together, assign tasks, and every change checked for who wrote it; remove a person, or withdraw an invitation, with a new key that they never receive ([user guide](USER_GUIDE.md#10-sharing-a-project), [security](SECURITY.md#sharing-a-project-with-another-person), [privacy](PRIVACY.md#people-you-share-a-project-with)). Also built: remove one of your own devices with the recovery phrase, or retire one, so that it can no longer sync ([user guide](USER_GUIDE.md#removing-or-retiring-a-device)); this does not yet change the keys it holds. Dogfooding remains, and container system tests of removal. Later phases: new keys when a device is removed; then several relays |
| v4 | M5: web UI | Pending | Not started |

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
  tasks, configuration, syncing your devices, sharing a project, scripting,
  and the terminal UI.
- [Architecture](ARCHITECTURE.md): how Tracker is built, with diagrams.
- [Security](SECURITY.md): what is protected and from whom, for users and for
  reviewers, and how to report a vulnerability.
- [Privacy](PRIVACY.md): what data exists, where, and who can see it.
- [Glossary](docs/glossary.md): the project's terms and the standards behind
  them.
- [Self-hosting a sync relay](docs/self-hosting.md).
- [JSON schemas](docs/json-schema.md) for scripts.
- [Neovim plugin](editors/nvim/README.md): Tracker from your editor.
- [Contributing](CONTRIBUTING.md): building, testing and releasing Tracker.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Tracker by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
