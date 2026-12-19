# 0009. Require at least two characters in new project keys

- Status: accepted
- Date: 2026-12-19
- Deciders: Tracker owner
- Supersedes: the minimum key length in [0007](0007-task-names.md); the rest of 0007 stands

## Context

[ADR 0007](0007-task-names.md) allows a project key of 1 to 10 ASCII letters or
digits, starting with a letter. Keys are part of every task name (`TRK-12`), and
a one-letter key such as `X-12` is hard to tell from other identifiers and says
little about the project. The owner wants keys of at least two characters,
decided with the other field limits (TRK-123).

Keys that already exist are in stored and synced ops, and every key ever
recorded must keep working for lookup (0007).

## Decision

A key given to `project add --key` or `project key`, or derived from a project
name, has 2 to 10 ASCII letters or digits and starts with a letter. A name that
would derive a one-letter key gets the fallback key `PRJ`. Keys of one letter
that are already recorded, locally or from another device, still apply and still
resolve task names; the minimum applies only to new keys.

## Considered options

### Option A — Minimum of two for new keys only — pros / cons

Keys say more, and nothing stored or synced breaks. Lookup and validation use
different minimums, which the code keeps in two functions.

### Option B — Keep 1 to 10 — pros / cons

One rule everywhere. Allows keys too short to be useful.

### Option C — Minimum of two everywhere, renaming one-letter keys — pros / cons

One rule everywhere, but renaming would change task names people already use,
and a device on an older version could add one-letter keys again.

## Consequences

- `normalize_key` keeps accepting 1 to 10 characters for lookup; claiming or
  deriving a key requires 2.
- The CLI documentation (now docs/user-guide.md) and the agent skill state 2 to 10.
