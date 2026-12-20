# 0012. Share an application crate and host the TUI in the tracker binary

- Status: accepted
- Date: 2026-12-19
- Deciders: Tracker owner
- Amends: architecture §4.1 (dependency rules)

## Context

M3 adds a TUI that must do what the CLI does for task management, with the
same rules, messages and formats
([design](../superpowers/specs/2026-12-19-tui-design.md)). The CLI's
application layer is private to `tracker-cli`: the write path (local
identity, clock, naming, daemon wake), name and project lookup, date,
priority and recurrence parsing, and the config front ends need. A second
front end cannot reach it.

Architecture §4.1 says front ends depend on core, store and sync, and never on
each other. Shipping the TUI as `tracker tui` from the `tracker` binary needs
the CLI crate to link the TUI.

## Decision

- A new `tracker-app` crate holds the application layer that front ends share.
  It depends on `tracker-core` and `tracker-store`. It returns data and typed errors and never prints,
  pages or reads the terminal. Sync, daemon, config editing, admin and
  completions stay in `tracker-cli`. Waking the daemon after a write stays in
  the binary too, which registers it as a hook (`set_after_write`): only the
  `tracker` binary can start a daemon, since that runs `tracker daemon run`,
  and so `tracker-app` needs no sync code.
- `tracker-tui` is a library: the ratatui front end, depending on
  `tracker-app`, `tracker-core` and `tracker-store`.
- `tracker-cli` builds the `tracker` binary, which hosts the TUI as
  `tracker tui` behind a default-on `tui` feature, and a `tracker-tui` binary
  that only starts the TUI.
- The rule becomes: front ends depend on core, store, sync and app. The
  `tracker` binary crate may host `tracker-tui`; `tracker-tui` never depends on
  `tracker-cli`. `scripts/check-crate-deps` enforces it, and `just` checks the
  CLI builds and passes its tests without the `tui` feature.

## Considered options

### Option A — `tracker-app` crate, TUI hosted by the binary — pros / cons

One set of rules in a library both front ends call; one binary, so the CLI and
TUI can never be different versions on one store. A large move out of
`app.rs` first, and default builds carry ratatui and crossterm.

### Option B — TUI depends on a public `tracker-cli` library — pros / cons

Least churn. The TUI pulls in clap, the pager and output formatting, and the
boundary between the two front ends drifts.

### Option C — Separate TUI binary crate — pros / cons

A smaller CLI-only build. Two things to install and release, and version skew
on one store: a newer build can upgrade the schema past an older one.

## Consequences

- The CLI's output, exit codes and JSON do not change; its tests are the check
  for each move.
- M4's browser peer may reuse parts of `tracker-app` that do not need SQLite,
  or keep its own layer; this ADR does not decide it.
