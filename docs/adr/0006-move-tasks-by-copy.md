# 0006. Move tasks between projects by copy and close

- Status: accepted
- Date: 2026-12-15
- Deciders: Tracker owner

## Context

Users need to move tasks between projects: to file Inbox tasks, and to empty a
second Inbox after joining an account ([ADR 0005](0005-account-identity-and-inbox.md)).
A project is the unit of sharing and encryption, so each has its own op stream.
The fold must ignore an op whose project differs from its task's project. Changing
a task's project in place would therefore need new rules across two streams.

## Decision

`tracker move` creates a copy in the target project and cancels the original, in
one local transaction. It uses existing op kinds only.

- The new `TaskId` is derived from the original ID and the target project ID, so
  the same move made on two devices gives one task.
- The copy keeps title, notes, due date, priority, labels, recurrence, assignee,
  status, and created and started times. It does not keep the explicit position
  or history.
- Only open tasks can be moved. An archived target, the current project, or a
  copy that already exists is an error.
- Dependencies are recreated only when both tasks move together. Others are left
  on the original, and the command warns and names them in both directions.

## Considered options

### Option A — Copy and close — pros / cons

Needs no change to the fold, the sync protocol or the export format, and never
reveals one project's history to another's future members. The task ID changes,
and a concurrent offline edit to the original stays on the cancelled original.

### Option B — Change the task's project in place — pros / cons

Keeps the ID and history. Later ops would arrive in a different stream from the
task's creation, possibly first, and a device may hold only one of the two
streams once projects are shared. Concurrent moves and dependencies need new
merge rules.

### Option C — No move — pros / cons

No work, but misfiled tasks must be retyped.

## Consequences

Depends on the fold rule that values from `task.create` lose to explicit edits
(Tracker task `d422`); without it a second device's copy could undo edits.
Cancelling the original stops it blocking tasks that depend on it, which is why
the warning covers both directions. Until both streams have synced, another
device can briefly show both tasks or neither. `view` can find the copy from the
derived ID, so no link field is stored.

A reopened recurring task that already has a successor is copied without its
recurrence, so it does not start a second chain. If one device moves a recurring
task's successor while another, offline, completes the same parent on a different
date, both chains continue, because merge rules do not reach across projects.

## Links

- [PRD §8.4](../prd.md#84-projects-labels-and-search)
