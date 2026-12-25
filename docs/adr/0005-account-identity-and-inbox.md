# 0005. Give each account one person ID and one Inbox

- Status: accepted
- Date: 2026-12-15
- Deciders: Tracker owner
- Amended by: [0022](0022-restamp-the-actor-when-a-store-joins-an-account.md), for the actor of the ops a joining device already holds

## Context

Every store creates a random account ID, actor ID and Inbox on first use. When a
second device joins an account, sync would give its owner two projects named
Inbox and two owner identities. Lookup by name becomes ambiguous, and tasks
cannot move between projects. [PRD §10.1](../prd.md#101-required-in-v1-so-sharing-fits-later)
also needs a project's owner to mean one person.
[ADR 0004](0004-sync-identities.md) separates relay and local identities but does
not join the local identities of several devices.

## Decision

Each account has exactly one person ID and one Inbox, stored as an encrypted
keyring record written by the first device. A joining device adopts both. If its
own Inbox has never held a task, it is archived; otherwise it is renamed and kept
as an ordinary project. The Inbox is then identified by ID, not by name, and
cannot be archived while sync is enabled. Existing ops are never rewritten.

## Considered options

### Option A — Shared record, rename the other Inbox — pros / cons

Uses only existing op kinds and keeps every task where the user put it. A user
who already used Tracker on both devices sees one extra project after joining.
They can empty it with `tracker move` ([ADR 0006](0006-move-tasks-by-copy.md)).

### Option B — Shared record, move tasks into the Inbox — pros / cons

Leaves nothing to clean up, but mixes two task lists without asking, and changes
the ID of every moved task as a side effect of joining.

### Option C — Derive a fixed Inbox ID from the recovery phrase — pros / cons

Needs no record. Stores created before sync already have random Inbox IDs, so
they would still need the rename, and it does not solve the owner identity.

### Option D — Leave both Inboxes — pros / cons

No work, but capture is ambiguous for every user with two devices.

## Consequences

Enrollment must read the keyring before it creates an Inbox or uploads projects.
Historical ops keep their original actor; until sharing exists, all of them
belong to the same person. After a join, `sync enable` tells the user about a
renamed Inbox and how to move its tasks.

## Links

- [Encryption specification](../sync-encryption.md#account-identity-and-inbox)
- [Architecture review, W4](../m2-architecture-review.md#w4-joining-a-device-duplicates-inbox-and-the-owner)
