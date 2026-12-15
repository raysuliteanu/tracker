# 0003. Track observed add operations for label and dependency removals

- Status: accepted
- Date: 2026-12-14
- Deciders: Tracker owner and implementation agent

## Context

`docs/architecture.md` §6.3 specifies add-wins sets for task labels and
dependency edges: a concurrent add must survive an offline remove that did not
observe it. The original M0/M1 operations carried only a single `task.label` or
`dep.remove` payload, so folding compared total-ordered HLC timestamps. An
unobserving remove with a later HLC could therefore erase a concurrent add.

## Decision

Introduce `kind_ver = 2` for `task.label` removals and `dep.remove`. Each
v2 removal records the `observed_adds` set of live add `OpId`s present in the
caller's view. Folding removes only those observed add stamps, leaving any
concurrent, unobserved add intact. Keep `kind_ver = 1` decoding and fallback
HLC comparison for historical M0/M1 operations.

## Considered options

### Option A — Keep timestamp comparison on kind_ver = 1 — pros / cons

No payload change, and older clients continue decoding every op. However, an
offline remove with a newer clock still drops a concurrent add, violating the
documented add-wins rule.

### Option B — Versioned observed-remove operations (kind_ver = 2) — pros / cons

Preserves the documented add-wins behavior, handles concurrent offline edits
without dropping unseen additions, and remains compatible with v1 log entries in
the historical corpus. Costs a larger removal payload containing observed add
`OpId`s and leaves v1 clients skipping v2 removals until upgraded.

## Consequences

`tracker-core` bumps `task.label` (for removals) and `dep.remove` to
`kind_ver = 2`, and `tracker-store` bumps SQLite schema version to 9 so cached
view registers rebuild with the updated format. Both v1 and v2 operations
converge in `fold` and pass historical replay.
