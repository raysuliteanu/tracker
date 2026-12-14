# M0 dogfood log

## Start

- Started: 2026-12-13.
- Required completion: after two weeks of daily use, on or after 2026-12-27.
- CLI installed with `cargo install --path crates/tracker-cli`, not run from `target/debug`.
- Real store: the default path reported by `tracker config path`.
- Initial backlog: 61 open tasks across M1, M2, later milestones, and the dogfood task. The M1/M2 work descriptions were seeded from `implementation-plan.md`.
- A full log export was captured before `tracker admin rebuild`; the rebuild completed with the same 61 open tasks.

## Exit checklist

- [ ] Use Tracker daily through 2026-12-27 for real work, including `~/src/contextus`.
- [ ] Record every discovered bug as a Tracker task and resolve blocking bugs.
- [ ] Confirm no data loss and that `tracker admin rebuild` matches incremental state.
- [ ] Complete `M0-7.6 Dogfood Tracker daily for two weeks; resolve all blocking bugs` in Tracker.

## Agent skill validation

On 2026-12-13, a fresh coding agent in `~/src/contextus` used only `skills/tracker/SKILL.md` to add, list as JSON, start, and complete task `d1c2cb1a-4dd8-4025-8bb1-7b8f090acfb9`. It did not edit project files or make commits.

Concurrent first-run initialization created two active `contextus` projects, which made name lookup ambiguous. The empty duplicate was archived, name resolution now prefers the sole active project, and the skill documents the full-UUID fallback. The discovered bug is recorded in the dogfood backlog.

The time-based gate remains open until this checklist is complete.
