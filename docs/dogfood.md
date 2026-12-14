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

The time-based gate remains open until this checklist is complete.
