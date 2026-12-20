# M0 dogfood log

## Start

- Started: 2026-12-13.
- Milestone gating: none. Real-world use continues in parallel with M1/M2 development and has no fixed-duration completion requirement.
- CLI installed with `cargo install --path crates/tracker-cli`, not run from `target/debug`.
- Real store: the default path reported by `tracker config path`.
- Initial backlog: 61 open tasks across M1, M2, later milestones, and the dogfood task. The M1/M2 work descriptions were seeded from `implementation-plan.md`.
- A full log export was captured before `tracker admin rebuild`; the rebuild completed with the same 61 open tasks.

## Evidence

There is no usage telemetry. Evidence comes from the local operation log. Run:

```sh
just dogfood-status
```

This reports task-affecting operations in every project by local calendar day (pass `--project NAME` to `scripts/dogfood-status.py` for one project), recent activity, and open bugs. It provides evidence for ongoing validation, not a fixed-duration completion gate.

To check rebuild consistency, compare state exports immediately before and after a rebuild:

```sh
before=$(mktemp)
tracker export --format state > "$before"
tracker admin rebuild
tracker export --format state | cmp - "$before"
```

## Ongoing validation checklist

- [ ] Use Tracker regularly for real work, including `~/src/contextus`.
- [ ] Record every discovered bug as a Tracker task and resolve blocking bugs.
- [ ] Confirm no data loss and that `tracker admin rebuild` matches incremental state.
- [ ] `just dogfood-status` shows recent real activity and zero open bugs.
- [ ] Keep `M0-7.6 Dogfood Tracker in parallel; resolve blocking bugs` active while dogfooding continues; elapsed time alone does not complete it.

## Agent skill validation

On 2026-12-13, a fresh coding agent in `~/src/contextus` used only `skills/tracker/SKILL.md` to add, list as JSON, start, and complete task `d1c2cb1a-4dd8-4025-8bb1-7b8f090acfb9`. It did not edit project files or make commits.

Concurrent first-run initialization created two active `contextus` projects, which made name lookup ambiguous. The empty duplicate was archived, name resolution now prefers the sole active project, and the skill documents the full-UUID fallback. The discovered bug is recorded in the dogfood backlog.

Dogfooding continues in parallel with later milestones and does not block them on a fixed-duration gate.
