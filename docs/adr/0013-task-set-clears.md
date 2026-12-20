# 0013. Tell a cleared field from an unchanged one in task.set

- Status: proposed
- Date: 2026-12-20
- Deciders: Tracker owner and implementation agent

## Context

`TaskSet` holds `Option<Option<T>>` for fields that can be empty: `None` leaves
a field unchanged, `Some(None)` clears it. Versions 1 and 2 encoded every field
with plain serde, so both became CBOR null and decoded as unchanged (TRK-185).
Every clear was lost while the command reported success: `reopen` kept the
start and completion times, and `edit --clear-due` and `--clear-priority` did
nothing. `admin rebuild` could not help, because the ops never held the clear.

`kind_ver` is honored forever (architecture §5.2), so existing bodies cannot
be read differently by fiat, and older clients skip versions they do not know.

A second gap showed up in review: status changes wrote only the times that
changed locally. If one device completes a task and another, not having seen
that, starts it later, the start wins the status but the completion time
survives, because only the first op wrote it.

## Decision

1. **`task.set` version 3.** An unchanged field is left out of the body; a
   null field is a clear. Edits and status changes write version 3. Ops that
   cannot clear (task numbers, import's occurrence links) keep versions 2 and
   1, so older clients still apply them.
2. **Versions 1 and 2 keep their meaning: null is unchanged.** One exception
   restores what was lost: every v1/v2 op with a status came from
   `transition()`, which clears the completion time for an open status and the
   start time for `pending`. A v1/v2 op that sets such a status also clears
   those fields. Edit clears in old ops cannot be recovered; nothing says which
   field was meant.
3. **A status change writes status, start and completion time together**, so
   the times always come from the op whose status wins.
4. Store schema version 20 refolds existing logs with these rules.

## Considered options

### Option A — New version, restore status clears, write all three (chosen)

Fixes new ops, repairs existing logs where the intent is certain, and keeps
status and times consistent under concurrency. An older client skips v3 ops
(with a warning) until upgraded, so its tasks lag until then, and it folds
v1/v2 status ops without the restored clears.

### Option B — New version only

Smaller, and leaves old ops exactly as they fold today. Tasks already reopened
keep stale times forever, and concurrent status changes can still pair one
op's status with another's completion time.

### Option C — Reinterpret null in versions 1 and 2 as a clear

No new version. Wrong for nearly every old op: each one wrote all fields, so
every edit would clear every field it did not set.

## Consequences

`tracker-core` decodes `task.set` by version (`TaskSet::from_legacy`), and
`Op::is_supported` accepts `task.set` version 3. Every device needs the new
client before its views agree again; `just sync-compare` shows differences
until then. A replayed or imported log gets the repaired state, but a state
export keeps whatever values it held.

## Links

- TRK-185
- [ADR 0003](0003-observed-add-set-removals.md), the earlier versioned op change
